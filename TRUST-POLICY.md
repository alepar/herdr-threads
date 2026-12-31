# herdr-threads trust policy

Status: adopted 2026-10-01; B5 guards implemented (epic `ht-rzi`). Normative for seat continuity, caller
attribution, receipt provenance and operator repair. Where an older design document requires adversarial
proof of who is calling, this policy supersedes it. C5's guard is owned by B4 (`ht-p03.2`) and is the one
guard still marked **required**. Amended 2026-10-02 for thread summaries and deadline extension (epic ht-1ip), and 2026-10-03 for the
`managed_launch` binding (ht-5n6), and 2026-10-03 for human receipt waivers, and 2026-10-10 for cooperative peer-data wording (ht-poh.41). Amended 2026-10-10 for the session-keyed binding vocabulary (ht-54r; implemented
end to end, swept by ht-54r.25: every provenance value below has a production writer), and 2026-10-11 for absorbing
the agy adapter into it (agy's conversation id is a harness session variable under `cooperative_env_session`).
Amended 2026-10-12 for the text accept's thread-scoped opening-mail display (ht-br0), bounded by the display walk's
ordinary stop and, with a live mod channel, by a bounded channel grace.
Amended 2026-10-12 for the consented Codex pane environment block (foreground configuration only; no seat,
binding, receipt or attribution rule changes).
Amended 2026-10-13 for message priority delivery (ht-yha.3): delivery rows are the bookkeeping of every message and
audience member, and receipts exist only for explicit ACK recipients (A8, A5a, A6).
Amended 2026-10-13 for the one-process composer wake (ht-327): several bindings of one process share its
composer for seat-level attention; no binding is chosen, merged, moved or ended.
Amended 2026-10-14 for service sends under D9 (ht-yha.47): a service send's receipts are only its explicit
non-human `recipients`; its joined snapshot gets priority-0 delivery rows (A8).
Amended 2026-10-14 for per-session pending views held only by bindings that can still be offered rows
(ht-yha.54): a binding disconnected other than by process exit drops its view and is re-seeded on reconnect;
no delivery or wake decision reads the seat-wide delivery-row state (A8).
Amended 2026-10-14 for connected-only pending views (ht-yha.57): every disconnect, process exit included, drops
the binding's view and its next connected transition re-seeds it from its cursors and display marks; a
disconnected binding costs publication nothing (A8).
Amended 2026-10-14 for cross-node sync (ht-5fr): node identity and key custody, replicated facts, origin
authority, peer identity binding, fork and clone repair, remote seats.
Amended 2026-10-15 for pre-upgrade preparations resumed after the priority upgrade (ht-yha.66): a v0.11
preparation that already staged a receipt for a non-ACK audience member finishes in that whole-audience receipt
shape, never a mixed one; the recorded `delivery_mode` also decides whether a read shows a `[pN]` row (A8).
Amended 2026-10-15 for the main v1 reconcile of cross-node sync
(`docs/superpowers/runs/2026-10-14-cross-node-sync/2026-10-15-cross-node-sync--main-v1-reconcile-design.md`):
`invitation.created` authority by issuer kind (a service or operator invitation names no inviter seat and is
authorized by its signing origin node), the 1:1 pair auto-join authored by each seat's own home node, the
`direct_auto_join` provenance value, and the node-local nudge threshold (N4, N5, A3).
Amended 2026-10-15 for `message.sent` apply (ht-5fr.43): author and recipient membership are not re-checked at
apply, an accepted limit in N4.
Amended 2026-10-16 for moved panes (C1): a pane Herdr moves to another workspace gets a new pane id with the same
terminal; the structural path already follows the seat, a stale caller pane id is refreshed through Herdr's resolution
of that exact id only when it maps to no seat, and ordinary allocation is refused while a resolved seat's terminal
shows at another target (no seat, binding or receipt rule changes).

Amended 2026-10-16 for cold-host startup (C2): an empty saved-seat recovery pass completes atomically with
coherent publication; nonempty reconciliation and C1 pending/retry/enrollment guards remain unchanged.

Amended 2026-10-27 for node status and seat status (ht-xg88): advisory peer and remote-seat status (N13 and the
cross-node accepted limit "Remote presence is advisory and lags"); no new provenance value.

Amended 2026-10-27 for seat recovery after a Herdr restart (ht-dtx0): a push-channel harness's in-process watch makes
its own session's `same_session` C1 claim, and the daemon keeps a C1 claim refused only for host evidence that is not
ready and decides it after the epoch's reconciliation (C1); no new provenance or wire value.

Amended 2026-10-31 for herdr-core closure (H1c-closure, ht-kqrt.67): an hc host's seats close on herdr-core's own
finality, keyed on `(keep, reason)` (D10, "hc host closure" under C2); a kept terminal waiting for a restart unresolves
its seat as recoverable and the core's restart of the same `tN` reattaches it (C1); no new provenance or wire value.

Amended 2026-11-05 for target absence (G5, ht-ma6i.4): an unresolved seat whose saved target coherent publications
of the current recovery do not show for 10 observed minutes retires (C2), reversibly when it holds a continuity key;
the retirement records `absence_evidence = restored_target_absent`, one accepted limit; no new wire value.

Amended 2026-10-27 for restored-pane retirement (ht-wpq4): a seat a new Herdr incarnation left unresolved retires
when the pane watched at its target closes within that incarnation and no claim names it for an observed grace
(C2); the retirement records `closure_evidence = restored_pane_closed`, two accepted limits; no new wire value.

Amended 2026-11-01 for peer launch onto a herdr-core (ht-kqrt.143): the launch gate of a peer-requested launch reads a
gate-only record on the `peer_requests` row and is released by its recorded creation, and this node's launcher
allocates the seat with `managed_launch` provenance before the gate opens (N15, the launch gate paragraph in H3, an
accepted limit); no new provenance or wire value.

Amended 2026-11-01 for local plain launch onto a herdr-core (ht-kqrt.186): a second gate-only record, on
`local_launch_gates`; the daemon allocates the seat with `managed_launch` provenance before the gate opens
(the launch gate paragraph in H3, an accepted limit); no new provenance or peer wire change
(`launch.local_gate_v1` is guaranteed by `PROTOCOL_VERSION = 10`).

Amended 2026-10-31 for persistently refused seats (ht-wp7n): a reconciliation pass records its marker past a
transition refused on 3 consecutive finished passes unless that transition is an unresolve (`MarkUnresolved`,
`UnresolveAwaitingTerminal`) (C2), one accepted limit; no new
provenance or wire value.

Amended 2026-10-27 for remote addresses (`SEAT@MACHINE`, phase 1): a seat name qualified by a machine is resolved
by that machine's daemon over an authenticated direct link, as a read (N14, the cross-node accepted limit "A
linked node answers remote resolution"); N13 unchanged; no new provenance value.

Amended 2026-10-28 for remote handoff and launch (`SEAT@MACHINE`, phase 2): a linked peer node may ask this node
to launch an agent here (a new tab or an existing pane), which this node decides against its own view and records
with the new provenance `peer_request:<node_uuid>` (A3, A5, N15; `peer_handoff:<node_uuid>` for a remote handoff's staged facts); a handoff to a seat on another node stays a set of
facts authored by the sender's node (N15); N5 unchanged; two cross-node accepted limits.

Amended 2026-10-28 for relayed user statements (skill guidance): a receiving agent acts on a statement a message
attributes to the human user as the user's own words, and a sender claims one only for what its own user explicitly
said in its session ("Recorded message claims", the accepted limit "Peer data is cooperative input, never
authority"); the daemon still decides nothing on these claims; no new provenance or wire value.

Amended 2026-10-28 for the handoff bootstrap send (ht-fne2): the registered Send of an automatic handoff that
launches its recipient raises no send-time unavailable-recipient warning for that recipient; its send-time ACK
deadline (A6) still reports a launch that never checks in (C4); availability is recorded unchanged; no new
provenance or wire value.

Amended 2026-10-31 for process continuity (ht-hsyg): after a new Herdr incarnation that kept the pane processes
alive (a live handoff, `herdr server live-handoff` / `herdr update --handoff`), the daemon reattaches a seat whose
top-level harness binding's own fingerprinted process lives in the session and controlling terminal of the shell
Herdr reports for the seat's saved target (C1 process continuity, C2); new seat-history provenance
`structural_process_continuity`; person seats stay under the restore holds; three accepted limits; no new wire
value.

Amended 2026-11-05 for the continuity key ledger (ht-ma6i.8): `bound_by` `check_in` and `service_reservation`
(C1 continuity key binding); one accepted limit; no seat moves on it yet.

Amended 2026-11-05 for the launcher-supplied continuity key (ht-ma6i.2): a new C1 way (*Continuity key*); new
seat-history provenance `cooperative_continuity_key`; a key conflict holds ordinary resolution of that target only; two
accepted limits.

Amended 2026-11-05 for shell continuity (ht-ma6i.1): after a new Herdr incarnation, the daemon resolves an unresolved
seat with no live process for the ht-hsyg path whose recorded shell fingerprint is still the shell Herdr reports at its
saved target (C1 *Shell continuity*); no binding opens; new seat-history provenance `structural_shell_continuity`; three
accepted limits; no new wire value.

Amended 2026-11-05 for reversible retirement (ht-ma6i.3): a `Closed` retirement of a seat that holds a continuity
key defers its job until the owning service un-retires or finalizes it (*Reversible retirement*, under C2); provenance
`service_unretire` and `service_finalize`; four accepted limits; every final retirement releases the key.

Amended 2026-11-26 for the service restore of a restart-held seat (ht-0f0r): `ResurrectSeat` also rebinds an
unresolved seat held by a Herdr restart (C2) onto its own saved pane, the operator's unresolved rebind taken by a v4
session (C1 *Service restore*); one new C2 hold-release path; `service_rebind` covers it with no `service_unretire`;
new service result `SeatAlreadyResolved`; one accepted limit (*Service restore of a held seat*); no new peer wire value.

Amended 2026-11-25 for seat resurrect (ht-eu3v): every `Closed` retirement is reversible; a keyless one is *timed*,
its obligations expiring 24 h and the seat finalizing 7 d after the close; `seat rebind --operator` (and the
`service_session_v4` `ResurrectSeat`) un-retires and rebinds a reversibly retired seat in one decision; any service
session may finalize a keyless one; new seat-history provenance `operator_unretire`, `window_finalize` and
`service_rebind`; new fact `seat.obligations_expired`; five accepted limits.

Amended 2026-11-06 for the Hermes gateway and the continuity key (ht-ma6i.23): a Hermes 0.22.1+ gateway session never
sees `HERDR_THREADS_CONTINUITY_KEY`, so a keyed Hermes clone behaves as a keyless one; one accepted limit; no new wire
value.

Amended 2026-11-06 for continuity key conflicts and episode facts (ht-ma6i.35, ht-ma6i.22): an alert-only conflict also
clears when the owner it was judged against unresolves, retires or moves; two episodes of one seat in one millisecond
read as one; one accepted limit; no new wire value.

Amended 2026-11-06 for target absence (G5, ht-ma6i.41, ht-ma6i.42): a target shown holding a pane a live seat (not
retired, or an open binding) names in the current incarnation counts as absent; a pane named only by a departed
claimant leaves the seat waiting; one accepted limit amended; no new provenance or wire value.

Amended 2026-11-06 for the continuity key (ht-ma6i.47): a session reattach binds a free presented key; the key's seat is
judged first among session matches; no new provenance or wire value.
Amended 2026-11-06 (ht-ma6i.49): the key inheritance accepted limit states that an inherited key reattaches an
unresolved seat in another pane; no new provenance or wire value.

Amended 2026-11-06 for the kernel boot id (ht-ma6i.44): process and shell continuity fingerprints carry the kernel boot
id, compared before any other fact; one accepted limit; no new provenance or wire value.

Amended 2026-11-06 for an unread key capability (ht-ma6i.45): a keyed caller never falls back to a keyless resolve or
claim; no new provenance or wire value.

Amended 2026-11-06 for the un-retire deadline shift (ht-ma6i.48): per-obligation frozen time, applied to late arrivals
from durable windows; no new provenance or wire value.

Amended 2026-11-14 for liveness under a stuck hold and several-target wakes (ht-hrbx, ht-esl): the liveness worker
judges a Herdr server's resolved seats once its reconciliation marker names the current recovery boot and epoch, even
while an unresolved seat keeps the hold armed, and applies a process-exit verdict only after a capture begun since the
process was read dead published with no outage in between; a several-target wake classifies the composer for its idle
gate. One accepted limit (a server that stays away keeps its dead bindings connected). No new provenance or wire value.

Amended 2026-11-14 for the opencode adapter (ht-vxdp.2): the opencode plugin enrolls top-level sessions through its
hook commands with a payload-declared role, and its `shell.env` hook carries the session claim
(`cooperative_env_session`, guarded by a pid echo); no invariant weakened, no new provenance or wire value.

Amended 2026-11-14 for the opencode plugin (ht-vxdp.4): the plugin's `watch` channel claims
`cooperative_mod_delivery` on the stored message its append returned, and a waking item appended into a running turn
is guaranteed a turn by the wake-pending rule; four accepted limits (a woken session the TUI is not showing, a
hand-resumed session with no wake until its first prompt, `serve`/`attach`, the consent-gated in-process permission
grant). No invariant weakened, no new provenance or wire value.

Amended 2026-12-06 for cross-restart wake quarantine clear (ht-sw3a): `ht human wake clear-quarantine --yes` clears
eligible prior-boot quarantined `wake_intents` rows (`cleanup_quarantined = 1`, `phase != 'armed'`, and
`owner_boot != current_daemon_boot` with neither row nor helper active on `current_daemon_boot`) with
`operator:local-user:<uid>` provenance under `wake.quarantine_clear_v1` (no `PROTOCOL_VERSION` bump, no DB schema
migration); `phase = 'armed'` and current-boot active rows are never cleared. Accepted risk: clearing a prior-boot
`Active`/`Unknown` `Add` row relies on the operator's assertion that no prior-boot helper is still live and accepts the
risk of a duplicate or delayed programmatic wake on that `replay_scope` if one completes late.

Amended 2026-12-26 for closed-loop wake target decorrelation and same-frontier wake cap (ht-elww): a native wake
targeting connected non-placeholder bindings checks receipt contact against those target bindings' native sessions
rather than any call claiming the seat (so a disconnected/superseded binding's calls never falsely settle a wake
targeting a connected binding; dormant and `managed_launch` targets keep seat-scoped contact), and the scheduler caps
submitted wakes at four (`MAX_SAME_FRONTIER_WAKES`) for one unchanged `(frontier, targets, programmatic_wake)` in
memory, lifting immediately on any newer attention frontier, target change, `programmatic_wake` flip, due programmatic
fallback, or clearing of actionable work (no new provenance, wire value, or schema migration; stale ACK refusal and
genuine lifecycle recovery remain unchanged).

Amended 2026-12-27 for idle `agy` parent wakes over background subagent status rows (ht-ka7p, user decision A2):
an idle `agy` parent whose own turn has ended (no Braille spinner above the composer and no `esc to cancel` footer)
wakes over a recognized status region below the composer holding active background subagent (`● Agent(...)`) and/or
timer/command rows, including when an inline `┃ ... ctrl+k approve · alt+j manage` subagent approval card is displayed
above the composer (isolated `agy 1.6.4` + `herdr 0.9.5` captures verified that submitting into `>` wakes only the
parent without approving or dismissing the subagent prompt). Drafts, parent running turns, help overlays, parent
permission prompts, unrecognized status-box rows, and the full-screen `alt+j` subagent approval picker (`↑/↓ navigate`
+ `> N.`, recognized by `screen_blocked`) remain refused. Accepted limit: an `agy` release in which an inline subagent
approval card intercepts Enter from the parent `>` composer would require re-gating on that banner (no new provenance,
wire value, or schema migration).

Amended 2026-12-28 for session-scoped receipts, writable subagents, and cross-node session messaging (ht-aulh):
receipt keys separate `TopLevelOfSeat` (`target_binding_id = ''`) from concrete `Session(B)` (`b<tag><8>`); writable
`subagent` bindings may send into active seat-joined threads or their own `ds<10>` 1:1 session-pair channels (zero
`memberships` rows), reopen their own archived `ds<10>`, ACK strictly their own `Session(self)` receipts
(`receipt_wrong_session` on foreign-only batches), advance their own cursors, and execute `summary` jobs, while
seat-wide governance fails with `top_level_required` and `--as <b_id>` enforces `caller_mismatch`; new binding-claim
provenance `cooperative_env_child` (`HERDR_THREADS_CHILD=1`, ignored across `managed_launch` placeholders and
`lineage_from` successors, after nested native subagent parent-attachment with `label = None`; `no_top_level_parent`
on unparented same-seat `TopLevelOfSeat` targeting; `session_disconnected` on disconnected/ended session targets);
cross-node replication via `thread.direct_session` v1 (`EitherSeatHome`), `message.sent_session` v1 (plus additive
`message.sent.sender_binding` and `wake_eligible = 0` on passive parent copies), `receipt.session_settled` v1
(`SeatHome(seat)`, held kind), and `AddrTarget::Session` / `AddrOutcome::Session`, gated strictly on destination peer
capabilities `session.msg.v1` + `addr.session.v1` (fast refusal vs `v5`/unlinked peers and `session_disconnected`
without authoring parked facts; whole-fact `parked_unknown` relay and upgrade convergence on `v5` peers); local
capability `session.messaging_v1` (A1, A3, A4, A5, A8, N4, N5, N14, Pi).

Amended 2026-12-30 for workflow child enrollment, `agy` child hook delivery, resume handle refresh, exact handle
addressing, and child-overdue parent wake isolation (`ht-w55z`): standalone non-interactive `agy` processes
(`-p`/`--print`/`--prompt`/`--output-format`/`--input-format`/`--json-schema`/`--print-timeout`/`acp`) without
`presence/<conv>.lock` and confirmed absent from `brain/<parent>` subagent listings attribute as standalone sessions
for daemon A2 Rules 1–3 classification (interactive witnessless `agy` remains fail-closed `Unattributable`);
standalone child bindings (`role = 'subagent'`, `agent_id = ''`) reconnect on a new process fingerprint after
`liveness_end_event` (same-PID late calls and `Superseded`/retired/unresolved rows stay disconnected) and refresh
`occupant_bindings.label` to the newly presented `HERDR_THREADS_CHILD_LABEL` (clearing a stale label when a new
process resumes without one); `PresentationConsumer::Hook` (`DeliveryPullV2` / `DeliveryConfirm`) decides subagent
scope from the canonical binding row and admits child `Stop` confirmation (`AgyHookStep::supports_subagent_observer_step`);
exact handle addressing (`<HANDLE>` on caller's local seat and `<SEAT>/<HANDLE>`) resolves uniquely connected child
bindings to frozen `b<tag><8>` IDs, refusing ambiguity or pane/named-seat collisions (`conflict`) and disconnected
handles (`session_disconnected`); and overdue `Session(B_child)` receipt conditions never wake the parent seat as
`affected_seat_id` (`warning_wakes_seat`), while preserving sender overdue warnings. No new provenance, peer wire
frame, or schema migration; local `SeatSessionsQuery` gains an additive `#[serde(default)] label` filter.

Amended 2026-12-31 for ambient workflow child placement (`ht-e1b7`): consumes `super` >= v0.52.0 ambient process-tree
environment variables `SUPER_WF_PARENT=<harness>:<parent>` (validated as non-empty `<harness>:<parent>` with no
control chars or whitespace) and `SUPER_WF_HANDLE` (validated against `valid_child_label`; `SUPER_WF_CLAIM` is never
read, logged, stored, or exposed). Explicit `HERDR_THREADS_CHILD=1` keeps `cooperative_env_child`; explicit
`HERDR_THREADS_CHILD=0` opts out of ambient fallback, ambient continuity-key suppression, and ambient handle adoption
while independent native Rules 1–3 still apply; an explicit named seat matching a valid non-empty `SUPER_WF_HANDLE`
(`HERDR_THREADS_SEAT_NAME == SUPER_WF_HANDLE`, missing values never matching) escapes ambient classification under
`Named` precedence; explicit `HERDR_THREADS_CHILD_LABEL` wins when present (empty or malformed returns `None` with no
fallback), otherwise validated `SUPER_WF_HANDLE` is adopted only in a qualified worker context (`child_hint ||
workflow_child`). Qualifying worker and parent-only bridge-seed contexts (`child_hint || workflow_child`) suppress
inherited `HERDR_THREADS_CONTINUITY_KEY` and decline C1 reattachment. Daemon A2 evaluates `CallerClaim.workflow_child`
strictly after native Rules 1–3, preserving marker-free Rule 1 `cooperative_env_session` on occupied Herdr/`hc` seats,
`managed_launch` placeholder + `lineage_from` precedence, and nested native subagent `resolve_parent` attachment with
`label = None`, while demoting named-holder M7, Hermes `process_spans_seats`, unoccupied named coordinator seats, and
unrecognized custom wrappers to `role = 'subagent'` (`cooperative_env_session`, no new provenance value or DB schema
migration). Daemon autostart and `hc` launch-gate (`child_env_scrub_list`), Hermes gateway `PANE_ENV`, `seat_filter`,
and test `SCRUBBED_PREFIXES` scrub `SUPER_WF_PARENT` and `SUPER_WF_HANDLE`. Local IPC bumps to `PROTOCOL_VERSION = 12`
(exact-version skew guard prevents mixed v11/v12 clients/daemons from misclassifying a workflow child) and advertises
local capability `session.ambient_workflow_v1`; peer sync wire is unchanged.

## Abstract

herdr-threads gives coding agents in Herdr panes a durable mailbox: threads, invitations, messages that an
agent recipient may be required to explicitly ACK, deadlines, and a safe wake when something is pending. Every one of those
features rests on two questions the system must answer about each request: *which seat is this*, and *who
acted*. A seat is a long-lived role ("the reviewer in the right-hand pane") that has to outlive everything
that happens to the processes behind it: daemon restarts, Herdr restarts, pane moves, `/clear`, session
resume, and an operator's repairs. An ACK is only worth recording if it says something true about who gave it.

The first design answered both questions adversarially: the daemon would prove, service-side, that a caller
was the top-level agent of its pane and not a subagent, a script or another agent impersonating it. That proof
needed evidence the host does not provide (current-execution attestation, synchronous transcript roots) and it
defended against an opponent who does not exist in the deployment: every agent, script and daemon involved
runs as the same local user, on the same machine, on behalf of the same person. Code running as that user can
already read the database, edit the files and type into the panes. A boundary against it is theatre.

The vision is therefore **cooperative honesty with conservative continuity**:

1. **Cooperate, don't police.** Agents are told what they may do (the top-level agent accepts and ACKs;
   subagents read and summarize) and are trusted to do it. The system does not try to stop a same-user
   program from lying. It refuses to fabricate evidence it does not have.
2. **Record claims as claims.** Every receipt says *how* it was attributed: a prompted top-level claim, a
   person who declared their pane human, a local-account operator decision. Provenance is the product; a
   reader of the record must be able to tell an agent's ACK from a person's.
3. **Never lose a role silently, never invent one.** When continuity is uncertain the system holds and asks;
   it does not guess, merge, or let a newcomer take a seat's place. Losing a seat strands its threads and
   obligations; misattributing one corrupts the record. Both are worse than a short wait for the operator.
4. **Decide against one view.** Each decision is made by the daemon, inside one transaction, against one
   canonical picture of the world: the daemon boot the caller addressed, the caller's own canonical binding, and the
   effective host observation. Clients and local files are hints.
5. **Use only evidence that exists.** A transition may depend only on evidence the production host adapter
   actually produces. Heuristics may suggest; they never move a seat or end a binding.

What follows turns that vision into invariants, names who may do what, and states the accepted limits
explicitly, so that a weakness is a documented decision rather than a surprise.

## Vocabulary

- **Seat**: a durable plugin identity for one role. Threads, invitations and receipts belong to seats.
- **Target**: a host target the seat is currently mapped to (a Herdr pane today; a name or a terminal as those hosts land). A locator, not an identity.
- **Binding**: one occupant record of a seat, keyed by (seat, harness, native session, agent id) with the
  agent id empty for a top-level session. A seat holds many bindings, each with its own `binding_id`, role
  (`top_level` or `subagent`, a subagent pointing at its parent binding), execution, the mapping generation,
  the daemon boot and host epoch it was recorded under, and its provenance. Liveness (connected or
  disconnected, with a process fingerprint) is a separate property from identity: a disconnected binding is
  still that session's binding. `seats.generation` is the seat's *mapping* generation, bumped only by rebind,
  unresolve and retire, never by a check-in.
- **Host boot / incarnation** (per host): one Herdr server process. A Herdr restart is a new incarnation; terminal ids
  and pane addresses from the old one prove nothing about the new one.
  For Herdr it is one server process; other hosts define theirs when they land. For a herdr-core (hc) host it is
  `hc-core:<core.id>` read from `hello` (ASCII, at most 128 bytes): the socket is only a dial address, a core
  restart, stop+start or update keeps the boot, and a different core id at a known locator is a new boot, so its
  seats get C2 holds and are never matched by `tN` alone (a wiped or cloned core is the accepted limit). The CLI reads caller-location environment in one place
  (`src/cli/caller_location.rs`); that reading is a hint, never authority.
- **Daemon boot**: one herdr-threads daemon process. A daemon restart does not change the Herdr incarnation.
  K5: an autostarted daemon is scrubbed of the pane- and terminal-scoped variables
  (`host::child_env_scrub_list()`) and reparented through `herdr-threads internal daemon-detach` (setsid, spawn,
  report the pid, exit), so no terminal sweep keyed on `HC_SCOPE` or on descent from a scoped process reaches
  it. The launcher then sees only the daemon's liveness (pid and start stamp), never its exit status.
- **Operator**: a request made with `--operator`, accepted when the kernel peer UID matches the daemon owner.
  This is the local account, not proof of a person.
- **Node**: one daemon and store per (machine, OS user, state dir). Nodes sync through signed facts (root spec
  `docs/superpowers/runs/2026-10-14-cross-node-sync/2026-10-14-cross-node-sync-design.md`, "spec" below).
- **node_uuid**: lowercase hex of the first 16 bytes of SHA-256(the node's Ed25519 public key); the node's
  replication identity, unchanged while the key exists.
- **Node tag**: the 3-character base62 prefix part of every public ID the node mints; derived from `node_uuid`
  and changed only by an applied `node.retag` fact (spec section 2).
- **Home node**: the node whose daemon created a seat; the only node that may author facts for it.
- **Remote seat**: a seat row whose home node is another node. It has no host, target or bindings here and is
  never occupiable on this node.
- **Fact**: a signed, hash-chained journal entry authored by one node (its origin) and applied by every node
  through the one ApplyEngine path.
- **Origin**: the node that authored and signed a fact.
- **Incarnation**: one generation of a node's log; a fork repair or restore starts a new one under the same key.

Read-only `seat inspect --binding-details` (guaranteed by `PROTOCOL_VERSION = 10`) exposes each listed open
binding's id, native session, connected state and observation provenance together. These are
canonical stored cooperative claims (A1–A3), not native attestation or proof that a session is
ready for work. Consumers check the exact session's entry, never a sibling's presence or the
representative `open_binding` scalar. Presence summaries are bounded by priority and byte budget
(connected top-level first, then connected subagents, then the most recently active disconnected
bindings, at most 3,584 JSON bytes); `seat.inspect_v2` reports `omitted_bindings` and pages every
retained binding newest-activity-first with its full identity, harness, role, liveness and
disconnect reason, while legacy v1 inspection omits those optional fields for protocol-10 wire
compatibility. Routine presence listings omit the added identity fields; the opt-in read changes
no binding, receipt, membership or authority.

## Continuity invariants

**C1. How a seat's mapping may change.** Only these ways:

| Path | Trigger | Recorded as |
|---|---|---|
| Structural reconfirm | Same terminal, same Herdr boot and incarnation; for an hc host the same `tN` under the same core id boot (ids are monotonic and never reused, so a finished `tN` never names another terminal), including the `tN` of a seat unresolved while its kept terminal waited for a restart that the core has now done | automatic, no new provenance |
| Cooperative continuity | A top-level lifecycle or turn event, or a push-channel harness's in-process watch for its own session (ht-dtx0), carrying the same native harness session id, uniquely matching a top-level binding (any of its bindings, not only the latest) of an unresolved seat; when several unresolved seats match, only those on which that session's binding was still open when the seat became unresolved (disconnect reason `seat_unresolved`) count, if there are any. The target must have no resolved owner. A resumed start claims wire source `resume`; an existing session's non-resume event on a pane without a resolved seat claims `same_session` | `cooperative_continuity` |
| Named continuity | A seat-acting resolve on the built-in named host of a name equal to the name of an unresolved named seat, with no live seat of that name. The seat keeps its id, history and obligations; no new seat is made. Retire ends continuity for good: a retired name mints a new seat | `cooperative_named_seat` (seat history only) |
| Process continuity (ht-hsyg) | After a new or unknown Herdr incarnation, a top-level harness binding (not human, `managed_launch` or subagent) of an unresolved seat (reason `other`) that its latest unresolve ended while open and connected, placed under an earlier incarnation than the current one, has a live fingerprinted process (same pid and start stamp, recorded under the current kernel boot id) that is the shell Herdr reports for the seat's saved target in the current incarnation or belongs to the session that shell leads, on that shell's controlling terminal; no other such binding of another seat saved at that target has its process in that pane (or unreadable), no kept C1 claim names the target, the pane has no resolved owner, and the session's unique C1 match is that seat at the judged generation | `structural_process_continuity` |
| Shell continuity (ht-ma6i.1) | After a new or unknown Herdr incarnation, an unresolved local unnamed seat (reason `other`) on a Herdr host, with a saved target, a recorded fingerprint of an earlier incarnation there and a newest top-level binding that is not `human`, has no live undeclined process continuity candidate, and the shell Herdr reports at that target is the fingerprinted process (same pid and start stamp, recorded under the current kernel boot id), leading its session, on the recorded controlling terminal; no other non-retired seat's fingerprint of the same kernel boot names that process, no other seat saved at that target has its process in that pane (or unreadable), no kept C1 claim names the target, and the pane has no resolved owner. A key conflict row on the target does not block it, and the decision clears the row. No binding opens (*Shell continuity* below) | `structural_shell_continuity` |
| Host session continuity (ht-iygh) | After a new or unknown Herdr incarnation, an unresolved local unnamed seat (reason `other`) on a Herdr host, holding no continuity key, with a newest top-level binding that is not `human` and a saved target the current publication shows; Herdr's agent record for that pane (one `agent.get` read) names a session equal to the native session of a top-level binding of the seat (not human, `managed_launch` or subagent) that its latest unresolve ended, placed under an earlier incarnation, and a kind equal to the Herdr agent kind that binding's harness adapter declares (`host_agent_kind`; today Codex and Claude). No other non-retired seat has a binding naming that session, no other unresolved seat is saved at the target, no kept C1 claim names the target or one of the seat's top-level sessions, the target has no hold-bearing key conflict row, and the pane has no resolved owner (*Host session continuity* below) | `host_session_continuity` |
| Pane continuity (ht-iygh D3) | After the host's reconciliation pass of the current recovery epoch, a top-level lifecycle or turn claim on a Herdr host whose harness and native session no binding of a non-retired seat names, at a pane with no resolved owner that is the saved target of exactly one unresolved, local, unnamed, keyless, not waiting, non-person seat left by a new incarnation (reason `other`), with no hold-bearing key conflict row on the pane, when no live session of that seat is known: no kept C1 claim names one of its top-level sessions or, other than the claim's own, the target, none of its bindings is connected, and Herdr's agent record for the pane (the C1 diagnostic read) does not name one of its top-level sessions under the kind that binding's harness declares (that session is live there; *Host session continuity*, with the same predicate, restores the seat for it). A kept claim of one of its sessions counts on any Herdr server of the node; one on the target counts on the target's server. A claim presenting a continuity key never takes a seat this way (its key's service decides its role). The claiming session's own binding opens as for any C1 reattachment. During lag such a claim answers `ServiceBusy` and is kept, so the worker decides it after the pass with no further event (*Pane continuity* below) | `pane_continuity` (seat history only) |
| Continuity key (ht-ma6i.2) | A top-level claim on a Herdr host presenting a reserved key bound to an unresolved seat, at a pane with no resolved owner, its native session matching no unresolved seat but the key's own, or matching the key's seat among others (the key's seat is then chosen). The session need not match any binding: the key is the evidence (*Continuity key* below) | `cooperative_continuity_key` |
| Operator decision | `ht human seat rebind`, `ht human seat resolve --new-seat`, `ht human seat retire`, `ht human seat rebind --replace` (each with `--operator`). These repairs attribute no person and are not refused in an agent session; the person-attribution override `ht human me init --operator` is (A4 *Agent to human*) | `operator:local-user:<uid>` |
| Service un-retire (ht-ma6i.3) | `UnretireSeat` by the service that owns the seat's continuity key, for a reversibly retired seat. The mapping only clears: the seat comes back unresolved with no target and no binding; it is placed later by a C1 path like any unresolved seat. | `service_unretire` |
| Operator resurrect (ht-eu3v) | `ht human seat rebind OLD --pane P [--replace NEW] --operator` on a reversibly retired OLD (keyed or keyless): one decision un-retires OLD (as `UnretireSeat` does, deadlines of what is still pending shifting) and rebinds it onto P (`--replace` retires NEW finally first, C3). No binding opens; the next lifecycle check-in in P enrolls onto OLD. A finally retired OLD is refused. | `operator_unretire` then `operator_rebind`, both `operator:local-user:<uid>` |
| Service resurrect (ht-eu3v) | `ResurrectSeat` from a `service_session_v4` session: the operator resurrect's decision, through the same fresh target observation, under the session's decision guard, for a reversibly retired seat (an unresolved restart-held seat is *Service restore*, the next row). A keyless seat: any v4 session; a keyed one: its key's owner. Its `replace` names only a bare NEW (no memberships, `InvalidRequest` otherwise) whose key, if any, is the service's own (`Unauthorized` otherwise). | `service_unretire` then `service_rebind`, both `service:<author>` |
| Service restore (ht-0f0r) | `ResurrectSeat` from a `service_session_v4` session for a local seat unresolved on a Herdr pane host, naming exactly its saved host and target, while that target is held (C2: an unreleased hold row or an unreleased baseline member while the baseline hold stands), after the host's first reconciliation pass of the current recovery epoch, with no kept C1 claim on the target or of the seat (its top-level sessions or its key). The operator's rebind of an unresolved seat, through the same fresh target observation, under the session's decision guard; no binding opens and the next lifecycle check-in in the pane enrolls onto the seat. The evidence is the service's explicit call naming the seat and its pane, never an inference by threads. Authority as *Service resurrect*. A seat already resolved on exactly that target answers `SeatAlreadyResolved` and changes nothing; lag or a kept claim answers `ServiceBusy`; `replace` is refused; anything else `NotFound` | `service_rebind`, `service:<author>` |

Named rule. The named host is not host evidence and never closes by absence: reconcile plans no
`BeginRetirement` and no `MarkUnresolved` for it, and the store refuses `RetireReason::Closed` for a named seat (only
an operator or the seat itself retires one). A named seat never rebinds onto a pane or terminal target, and a pane or
terminal seat never rebinds onto the named host (cross-kind refusal in `rebind_unresolved_seat`, which also skips a
host kind outside the implemented set); cooperative continuity by native session never matches a named seat. The named
host never satisfies `wait:host`: an own-seat restore needs a Herdr or herdr-core host row, and an unnamed
restored seat goes to a host row only when every non-named host row of the node has one kind (else the entry waits
for the operator on `wait:host`). When stale, unattachable, or kind-mismatched non-named `herdr_hosts` rows with zero
durable seat/binding/continuity references block `attach_host` or keep non-named host kinds mixed on `wait:host`,
the operator clears them with `ht human host prune --yes` (`operator:local-user:<uid>`; never prunes `named`, live
attached hosts in `HostIndex`, any host whose probe is inconclusive such as timeout, cancellation, exhausted budget,
or transient failure on an existing socket, or any host row referenced by durable seat, binding, or continuity history;
dead-socket unseated session detachment is scoped strictly to the `--host` / `--endpoint` selection).

Continuity key binding (ht-ma6i). A registered service reserves a continuity key
(`store::continuity_keys`), bound to at most one seat, a seat holding at most one key. `continuity_keys.bound_by`
records the evidence for the binding: `check_in` means the agent presented the key on its own check-in;
`service_reservation` means the service asserted it, naming the seat in `ReserveContinuityKey`. A reservation that
names a seat is accepted only for a local, resolved or unresolved, unnamed seat on a Herdr host; threads does not
record who resolved the seat, so that state is the whole guard. The binding moves nothing: it writes no seat row and
no seat history, and reattachment still needs an agent presenting the key.

**Continuity key (ht-ma6i.2).** A launcher presents a reserved key on `ContinuityCheckIn`, `ResolveSeat` and `CheckIn`
(`continuity_key`, guaranteed by `PROTOCOL_VERSION = 10`). It is cooperative evidence, like a resumed session id: any same-uid process
could present it. The daemon judges it in the deciding transaction after the target and evidence guards, with one pure
judge (`store::seats::key_verdict`) at all three entry points. "Lag" is a host whose first reconciliation pass of the
current recovery epoch has not run. Only pane seats on a Herdr host: a key presented on another host kind is ignored, a
named seat's continuity being its name and a herdr-core terminal's its core.

| The key K | At a pane with | Outcome |
|---|---|---|
| unreserved | anything | ignored; today's behaviour |
| bound to S, S unresolved | no resolved owner, a claim | S reattaches through the C1 transaction: hold released, successor `cooperative_top_level` binding, `cooperative_continuity_key` in seat history, the pane's conflict row cleared |
| bound to S, S unresolved | no resolved owner, a claim whose session's C1 match is another seat | conflict `session_matches_other_seat` |
| bound to S, S unresolved | no resolved owner, no claim (`ResolveSeat`) | refused definitively with `ContinuityKeyPending`: no seat, no rebind, no conflict row, no alert |
| bound to S, S resolved here | the same seat | no-op |
| bound to S, S resolved elsewhere | no resolved owner | conflict `key_live_elsewhere` |
| bound to S, S `retired` | no resolved owner | conflict `key_retired_reversibly`; no new seat. A key with a seat row implies its retirement is not final, because finalization releases the key |
| bound to S | a resolved owner T != S | conflict `pane_owned_by_other_seat`; T keeps working, unbound |
| reserved, unbound | seat T with no key | bound to T with `bound_by` `check_in`, at T's check-in or resolve |
| reserved, unbound | seat T holding K2 | conflict `seat_holds_other_key`; T keeps working, K stays unbound |
| reserved, unbound | no owner | C1 by native session if it matches, else ordinary enrollment under ordinary guards; bound to the resulting seat at that enrollment or its check-in |

A claim whose session reattaches a seat through cooperative continuity, presenting a free reserved key, binds that key to
the seat in the same transaction (`check_in`) when the seat holds no key.

During lag, a pane with a resolved owner or a key whose seat is resolved answers `ServiceBusy` and records nothing: a pass
can still unresolve either. A claim answered so is kept with its key (`kept_continuity_claims.continuity_key`) and the
observation worker decides it after the pass with no further event. A check-in commits rather than refuses: it binds, or
records an alert-only conflict, and during lag records nothing. A retired seat is not lag-dependent.

A conflict that refuses a claim or a resolve is recorded through `store::continuity_keys` after the refused transaction
rolls back, so it survives the refusal; the refusal is definitive, never retried or kept, and it moves no seat. One row
per pane; one alert when the row is new or its key or kind changed. `key_live_elsewhere`, `key_retired_reversibly` and
`session_matches_other_seat` hold: while the row stands and the pane has no resolved owner, ordinary resolution of that
target (`ResolveSeat`, top-level enrollment, `me init`, bootstrap creation) is refused with `continuity key conflict
<kind> on <pane>`, its own cause and never the restore-hold text. C1, process continuity, shell continuity and operator
repair do not pass through that check. A row clears on any rebind onto the target (a later claim from the pane included),
on an operator fresh seat there, when a reconciled coherent publication no longer shows the target, and when the key it
names is released. `pane_owned_by_other_seat` and `seat_holds_other_key` never hold: the pane's owner resolves and checks
in as ever, a claim there is answered `TargetAlreadyOwned` as a keyless one is, and the row clears at the check-in of an
owner other than the one it was judged against, and when the owner it was judged against stops owning the pane: it
unresolves, retires or moves (`clear_alert_only_of_departed_owner`, in the same transaction as the seat's transition). A
replicated final retirement of a local seat row does not clear it; the next check-in on the pane does.

A claim with no key, and a keyless resolve or check-in, digest and behave as before, except that a pane under a holding
conflict row refuses them like any ordinary resolution, and a keyless hook there ends quietly; one with a key digests
under its own domain.

The client reads `HERDR_THREADS_CONTINUITY_KEY` through one helper (`caller_continuity_key`) and sends it only for a
top-level, non-subagent caller (`PROTOCOL_VERSION = 10` guarantees support); an invalid value is absent, with no
diagnostic. A hook presents it on its C1 claim, enrollment and check-in, and the watch on its claim. `ResolveSeat` presents
it only for the caller's own pane. The retained continuity intent stores the key, a replay presents it, and a changed key
records a fresh intent. A hook answered with a key refusal (a conflict or `ContinuityKeyPending`) succeeds with no enrollment
and shows the model nothing; the refusal goes to its stderr diagnostic and the next event presents the key again. A keyed
claim answered `ServiceBusy` keeps its intent the same way, unseen, and never falls back to a keyless enrollment. Limits:
*Hookless harnesses and the continuity key*, *Key inheritance outside threads* (`## Accepted limits`).

A herdr-threads daemon upgrade can leave a still-running native session needing recovery;
C1 does not require that session to restart or emit a resumed SessionStart. Non-resume
hooks attempt C1 only without a resolved pane mapping, so steady turns do not probe or
replay continuity. Resume keeps its existing fresh-target probe even when the mapping
appears resolved, and a lifecycle event presenting a continuity key probes the same way: a restored
pane keeps its id, so a fresh keyed agent's pane can read resolved until the first pass, and its
claim must be kept then, because it may have no later event. Both claims use the same canonical unique-candidate and ownership
guards; neither permits a new native session to take an old seat except through *Pane continuity*
(ht-iygh D3), which needs the pane to be the saved target of exactly one unresolved seat. Subagents, child
agent ids, `plugin_context:` sessions, human and `managed_launch` candidate bindings
remain excluded. Claims and replay are cooperative, not process attestation. Existing
resume operation digests stay compatible; `same_session` has a separate digest domain.
`PROTOCOL_VERSION = 10` guarantees `same_session` support (`skew_guard` enforces exact protocol equality).
On a transient non-resume attempt the hook retains the same durable intent for
the next eligible event, reports pending recovery and never ordinary-enrolls.
It does not spend the remaining callback in a retry loop; explicit resume keeps
its bounded retry window. This leaves fast failed probes time to report advisory
harness evidence after check-in, under the existing shared callback deadline.

**Watch claims (ht-dtx0).** A push-channel harness (today the Claude mod) runs `watch` inside the harness process
for the session the mod serves. When the watch's pane maps to no seat it can register on, the watch submits that
session's `same_session` claim once per run, through the same pane continuity journal as the hooks (a pending
intent of the same session, such as a resume the daemon kept, is replayed under its operation key), guaranteed by
`PROTOCOL_VERSION = 10`. The claim carries the harness process's fingerprint and
the session id the harness engine reports; every C1 guard above applies unchanged. A watch with no daemon reachable
ensures one, as a lifecycle hook does (a live owner is never displaced).

**Kept claims (ht-dtx0).** A C1 claim refused only because the evidence is not ready, that is with a refusal the
hook itself would retry (`cli::retry::is_continuity_refusal`: reconciliation lag, a failed, superseded or raced host
read, writer admission, budget), is kept by the daemon verbatim: one row per (Herdr server, target, harness, native
session), at most 256 in all, for at most one hour from the session's first such claim. A definitive refusal (no
match, several matches, an owned or unusable target, an invalid claim) keeps nothing and drops any kept copy. A
claim, kept or decided, for a session some binding already names supersedes the same process's (same liveness
fingerprint's) kept claims for other sessions on that target: a process that `/resume`s into another seat's session
has left the sessions it claimed before, so their older claims never reattach a seat to a pane that now runs another
seat's session. A claim for a session no binding names (a `/clear` successor, which no seat matches) supersedes
nothing. The
reply to the session is unchanged. After each completed reconciliation pass of the current recovery boot and epoch,
the observation worker decides each kept claim through the ordinary C1 transaction against the canonical view (A2),
under its own operation key, so the session's later resubmission replays the same result. Each decision makes two
bounded Herdr reads, as at intake: the C1 `agent_session` diagnostic and the target read, which is the lane's own
(no extra capture, no wait for one); so at most two reads per claim per pass. A kept claim records the kernel boot id it
was kept under beside its liveness fingerprint (ht-22wz), as bindings do. A kept claim whose fingerprinted process has
exited, or whose recorded boot is not the running one or is unknown (an unreadable boot, or a claim an older daemon kept
before the boot was recorded), is dropped undecided: a reboot can repeat a pid and start tick; a decided one, either way, is dropped, but never a newer claim that replaced the row
meanwhile. The claim and its evidence are the session's own; the daemon only defers the decision. Client-local intent
files are never read by the daemon.

Seats are never merged. Pane labels, saved addresses, terminal-id hints and Herdr's agent field may *suggest*
candidates in diagnostics; they never move a seat, allocate one, or end a binding. One exception, decided by the user
on 2026-11-27 (ht-iygh D1): C1 *Host session continuity* moves an unresolved seat back onto its own saved pane when
Herdr's agent kind and session there equal the harness and session of the binding the seat's unresolve ended.
A seat-argument name is a locator that the CLI resolves once to a canonical seat before submission, and never moves a
seat or ends a binding. Lookup slots (reads, operator repair, `handoff --existing`) never allocate. Invite and
ACK-recipient names allocate where their pane forms (`--pane`, `--require-ack-pane`) already do; direct send by name
or pane ID (`send --seat`) is a new guarded allocation surface (spec D4), with no prior pane form. Every such
allocation is an ordinary guarded `ResolveSeat` that runs only after every seat argument has resolved and after the
caller derivation and the stage's capability gates; refusals that run later (the selection and mapping checks, the direct-send claim and caller-binding checks) can leave an idempotent guarded seat for a real pane. Operator repair by name (`seat retire`, `rebind`,
`--replace`) acts only on the one seat the name resolves to through the current canonical mapping (lookup,
never allocation) when the name matches exactly one pane anywhere in the topology: it never uses proximity tiering,
and a name matching more than one pane is refused with the candidate list, requiring the seat ID. The chosen seat is
shown on the `resolved:` line, with the operator still deciding via `--operator`; the name is
not heuristic continuity evidence and moves no seat by itself.

**Moved panes.** Herdr renames never change a pane id, and moving a pane inside its workspace keeps it. Moving a
pane to another workspace (`herdr pane move --workspace`/`--new-workspace`) gives it a new pane id with the same
terminal id in the same Herdr incarnation, and the processes already running in it keep the old `HERDR_PANE_ID`
(observed on every listed Herdr release, 0.9.1 through 0.9.5). Three rules keep such a pane's role:
- The structural path follows it: a coherent publication that shows the seat's terminal at another target moves the
  seat's mapping there (reconciliation `Move`; same terminal, boot and incarnation). This is the existing
  structural evidence, not a new kind.
- A caller whose pane id maps to no seat (CLI caller derivation, hook seat lookup) asks Herdr once for the current id
  of that exact pane (`pane.current` with the caller id; Herdr answers an earlier id of a moved pane with its current
  record and `pane_not_found` for an id it never issued, and never substitutes the focused pane), then repeats the
  lookup there. The refreshed id is a locator, like `HERDR_PANE_ID` itself; the daemon's mapping still decides the
  seat. A held or unresolved seat at the caller's id is never looked past, a failed or unchanged answer keeps
  today's lookup, and a saved person context recorded at the old id is re-pointed to the seat's current target.
- Ordinary allocation (`ResolveSeat`) is refused as transient while the observed terminal belongs to a resolved
  seat at another target in the same boot and incarnation: the pane moved and reconciliation has not followed it
  yet. The retry after that pass resolves the existing seat; one terminal never gets a second seat this way.
A new Herdr incarnation is unchanged: C2 holds apply, and old ids prove nothing there.
On a node every rule is per Herdr host: the current-id read goes to the caller's own claim host, and the moved-terminal
refusal considers only this node's local seats on that host (a remote seat has no target here and is never moved).

**C2. Restore holds.** After a new or unknown Herdr incarnation while nonretired seats exist, every saved
seat whose continuity is not structurally proven becomes unresolved, and the daemon takes a coherent baseline
of current targets. Every unowned target in that baseline is **held**: ordinary resolution (`seat resolve`,
`launch`, top-level `SessionStart` enrollment, `ht human me init`) refuses it with inspect / rebind / fresh-seat guidance. Panes authoritatively created
after the baseline are not held. Holds are durable and survive daemon restart. A hold is released by:
operator rebind or fresh seat on that target; cooperative continuity on that target (C1); a service restore of the
seat saved at that target (C1 *Service restore*); host session continuity of the seat saved at that target (C1);
or, per Herdr server,
when no unresolved nonretired seats of that server remain (implemented, nothing left to protect). Holds, the
baseline and observed targets are keyed by the Herdr server (`host_id`), because target ids are unique only
within one server: a coherent snapshot of one server resolves, unresolves or retires only the local seats whose
`host_id` is that server, and never touches another server's seats, holds or baseline.

Per-target holds (2026-11-27, ht-iygh D2, the user's decision). The baseline hold holds every unowned baseline
target only until the server's reconciliation pass of the current recovery boot and epoch has run (before it, a
seat can still read resolved on the dead incarnation). After the pass, a baseline target is held only while an
unresolved, not waiting, local seat of that server is saved at it (`baseline_target_held_sql!` in
`store::effective`, read by `effective_recovery_disposition` and the held-target count): every other pane resolves
and enrolls as one created after the baseline would. A baseline captured while unresolved seats already exist marks
held for repair (an explicit hold row) only a target an unresolved seat is saved at. One unresolved seat holds its own
saved pane, never the whole server. The flag itself (`baseline_hold_unclaimed`) and its lift are unchanged, so the pre-pass liveness freeze stays.
Accepted limit *Restore hold covers saved targets only* (below).

For a new recovery boot/epoch with no nonretired local seats on that server and no baseline hold,
the saved-seat reconciliation pass is empty. Its marker is committed in the coherent publication's
transaction, so a cold host's first continuity decision can establish a no-match without waiting for
a worker iteration. Hosts with saved seats or a hold still require their ordinary reconciliation pass;
this grants no enrollment around pending recovery and adds no non-resume hook retry.

The reconciliation marker means nothing this pass planned can still add a C1 candidate or a seat to protect; it does
not mean every planned transition applied (ht-wp7n). A pass records it past a refused transition only if the refusal is
non-transient, repeated for the same seat, seat generation, reason and action on 3 consecutive finished passes of the recovery
boot and epoch (a pass cut short by a store error counts for nothing), and its action is anything but an unresolve (`MarkUnresolved`, `UnresolveAwaitingTerminal`). An `OwnHistoryHold` deferral (`ServiceBusy`, `"own history catching up"`) on a seat's retirement transition is isolated per seat as an `own_history_hold` refusal under this same rule (ht-28jx), so healthy higher-ordinal seats still reconcile and the pass can finish while own-history catch-up runs; all other store errors (`StoreBusy`, `DeadlineExceeded`, `Cancelled`, `HostUnavailable`, `StoreCorrupt`, `Internal`) continue to abort the pass fail-closed so the marker never advances past a broken or interrupted store read/write. Any other action means the seat is already unresolved, where it
keeps blocking the hold lift, or proven in the current incarnation, so the pass would not have unresolved it: it adds
no C1 candidate and no seat to protect. The refused seat is replanned on every pass and stays named in the daemon log
and Health; an unapplied carry ends in the ordinary unavailable path (C4), and target ownership stays as last applied: after a
refused `Move` the seat still owns its old target and the destination has no resolved owner, which is what the kept and
process continuity guards then read at that target. The run is daemon memory: a restart proves
it again. Health's `last_reconciliation_at` stays refusal-free only, so it can lag the marker. Refused transitions are
never evidence, so no seat moves or is unresolved because of them. Accepted limit: until the marker first names the
recovery boot and epoch, a resolved seat whose `MarkUnresolved` keeps being refused holds it back, and with it the hold
lift, kept and process continuity and the restored-pane grace: it looks resolved on a dead incarnation, so lifting
holds or finalizing a no-match past it could seat a session twice. The operator repairs that seat.

Restore holds block resolution, not mail (ht-iygh D5): direct send (`send --seat`, pair ensure) and `handoff
--existing`, local or through the home node's check, reach a nonretired seat that is unresolved or on a held target,
as a thread send does; the mail queues to the seat id the sender named, ACK deadlines run from send time (A6) and the
sender sees `recipient_unavailable`. Pane-form addressing of a held pane and handoffs that launch a pane keep their
live-pane checks.

**Pane-close retirement (ht-54r.14).** A pane absent from a coherent snapshot of the *same* Herdr
incarnation retires its seat, however many session bindings the seat holds. The retirement fence disconnects
every connected binding with reason `seat_retired` through the one `store::bindings::disconnect` transition
(side-effect hooks run) and ends every open binding; a binding already disconnected keeps its own reason.
Memberships retire, receipts settle recipient-retired and invitations close, all seat-level, when the retirement
finalizes (a close is reversible: *Reversible retirement* below; a keyless one finalizes 7 d later, its obligations
expiring at 24 h). The seat record and every `binding_cursors` row persist, for undo and herdr-graph. A new or unknown incarnation never retires: it
yields unresolved seats under the C2 restore holds above, and each binding ends with reason `seat_unresolved`
so the same session can reopen it after a rebind.

**hc host closure (D10, H1c-closure).** A herdr-core host closes a seat on the core's own finality, read from one
coherent capture (`hello` and `events.subscribe{}` on one connection) of the same core id. The capture keeps every
local record, live and finished, with its `reason` and `keep`, and drops `machine/tN` mirrors; only `state=="live"`
records are present targets. Events (`finished`, `removed`) are hints to capture, never closure. The rule follows
`Registry::finish`: a finish leaves the terminal `live` (pending restart) only when `keep` is true and the reason is
one of `holder_lost`, `stopped_by_restart`, `server_stop`, `host_shutdown`, `signaled`; every other finish is final and
the core never revives it or reuses its id.

| Capture shows for the seat's `tN` | `keep` | Reason | Effect on the seat |
|---|---|---|---|
| `finished` | false | any | retired through the pane-close fence |
| `finished` | true | `exited`, `killed`, or a reason this build does not know | retired through the pane-close fence |
| `live`, no holder | true | `holder_lost`, `stopped_by_restart`, `server_stop`, `host_shutdown`, `signaled` | unresolved (`host_invalidation`, recoverable); bindings end `seat_unresolved`; the core's restart of the same `tN` reattaches it (C1 structural) |
| absent (pruned, `removed`) | either | any | retired through the pane-close fence, whether the seat is resolved or unresolved |
| `live` with a holder | either | none, or an unknown reason | nothing |

An unknown reason on a `finished` record is final (the core already decided it); on a `live` record it changes
nothing. A record `state` other than `live` or `finished`, a reply with no usable core id, a failed `hello` and a
failed snapshot each freeze the observation, which closes nothing and ends no binding. Accepted limit: a record
state this build cannot read freezes observation of that whole core until an upgrade; its seats keep their state and
messaging keeps working, the core reads unavailable in Health, and its closures wait. One unknown record is never
evidence against every seat on the core. An agent that exits inside a live shell-rooted terminal is not a terminal finish: it ends
only that binding and the seat stays resolved. One capture or several that reach the same final state give one
outcome. A different core id at a known locator is a new boot: its seats get the C2 restore holds above and are never
matched by `tN` alone, while a restart, stop+start or update of the same core id (the event sequence begins again) is
the same boot. Accepted limit: the core id is the only boot evidence, so a core whose state was wiped and recreated
with the same id, or a clone of a core's state directory, is indistinguishable from a restart and can show another
terminal under a saved `tN`.

**Process continuity (ht-hsyg).** A new incarnation can keep the pane processes alive: a Herdr live handoff
(`herdr server live-handoff`, `herdr update --handoff`) passes each pane's terminal to a new server process, which
assigns new terminal ids. Old ids still prove nothing. What carries over is the process: after each completed
reconciliation pass of the current recovery boot and epoch, and after the kept claims (the sessions' own word), the
daemon walks the unresolved seats (reason `other`) a page at a time. A seat's candidates are the top-level harness
bindings its latest unresolve ended while open and connected (`seat_unresolved`, placed at the generation that unresolve
bumped from) that carry a liveness fingerprint and were placed under an earlier Herdr incarnation than the published
one, so a same-incarnation unresolve is never this path's. If a candidate's fingerprinted process is still the same
process (pid and start stamp) and is the shell Herdr reports for the pane at the seat's saved target, or belongs to the
session that shell leads, with that shell's controlling terminal, the seat's newest such binding is reattached there
through the C1 transaction: provenance `structural_process_continuity` in seat history, the pane's hold released, the
binding reopened under its own session and fingerprint. The saved target only selects the pane to ask (one `pane
process-info` read per seat, no scan); the kernel session and terminal are the evidence. A cold restart cannot satisfy
it: the old shells are gone, and a process that survived the hangup lost its controlling terminal. Nothing is decided
while a candidate of another seat saved at the same target has its process in that pane or cannot be read (the pane's
process could be either's; every such seat is listed, never a bounded page), while a kept C1 claim names the target,
when the pane has an owner, or when the session's unique C1 match is not the judged seat at its judged generation; nor
on an unreadable fact. The kernel boot id (Linux `/proc/sys/kernel/random/boot_id`, macOS `kern.bootsessionuuid`) is
recorded with the fingerprint by the daemon; a fingerprint of another boot never matches (a reboot can repeat a pid,
start tick and terminal), and an unreadable boot id on either side decides nothing. A candidate the facts rule out, or
that a definitive C1 refusal answers, is not read again for 10 minutes for that seat generation and fingerprint; that
memory is the daemon process's own (a restart forgets it). A gone process, an unread fact or a not-ready refusal is
retried next pass. Person seats, named seats (their continuity is their name) and `managed_launch` bindings are not
covered, and a host with no pane shell read (named, herdr-core) decides nothing here. The decision is the C1
transaction, so the cross-kind rebind refusal holds.

**Shell continuity (ht-ma6i.1).** A seat with no live agent has no binding process for the path above: a bare pane (also
the pre-agent clone's shape), an agent that exited, a launch that never checked in. Its pane's shell survives a live
handoff all the same. After each completed reconciliation pass the observation lane records a local fingerprint
(`seat_shell_fingerprints`: pid, start stamp, session, controlling terminal; never replicated) for up to 16 resolved
local unnamed seats on a Herdr host with no row for their current (boot, incarnation, terminal), by one `pane
process-info` read and the process table, under a cursor, so an unreadable shell cannot starve the rest. A terminal's shell
does not change while its id stands, so a current row is never read again. A seat proved on another incarnation than the
published one records nothing. A named or hc seat never has a row. Allocation asks the lane for a capture, so a new seat's
row needs no other trigger.

After the ht-hsyg path, the lane judges each unresolved seat (reason `other`) a new incarnation left at a saved target
with a fingerprint of an earlier incarnation there. A seat whose newest top-level binding has harness `human` is out of
scope and stays an operator case. A seat with a live candidate ht-hsyg has not declined is left to that path, which also
reopens a binding. The saved target only selects the pane to ask, one read per seat; the kernel facts are the evidence:
Herdr's shell pid equals the recorded one, that process is alive with the same start stamp, it leads its session, and its
controlling terminal is the recorded one. A cold restart cannot satisfy it: the old shells are gone. Nothing is decided
when another non-retired seat's fingerprint names the same process (a retired seat's row, including a reversible seat's,
is no rival), when another seat saved at that target has its process in that pane or cannot be read, when a kept C1 claim
names the target, when the pane has a resolved owner, or on an unreadable fact. The kernel boot id (Linux
`/proc/sys/kernel/random/boot_id`, macOS `kern.bootsessionuuid`) is recorded with the fingerprint by the daemon; a
fingerprint of another boot never matches (a reboot can repeat a pid, start tick and terminal), and an unreadable boot
id on either side decides nothing. A candidate the facts rule out, or that a definitive refusal answers, is not read
again for 10 minutes, keyed by (seat, generation, pid, start); a dead shell, an unread pane and a not-ready refusal are
retried next pass.

The decision is its own transaction, pinned to the judged seat and generation, under a daemon operation key per (seat,
generation, pid, start): `rebind_unresolved_seat`, which clears a key conflict row on the target (that hold binds only
ordinary resolution), the pane's hold released, the structural proof recorded so later passes reconfirm the seat, and one
`allocation_decisions` row of kind `structural_shell_continuity`. It opens no binding: there is no session to attach, so
the seat stays unavailable until an agent checks in on the now resolved pane. A row is deleted when its seat retires
finally and when it is un-retired, so a replaced seat in a surviving shell recovers on the next handoff.

**Host session continuity (ht-iygh D1).** A cold Herdr restart kills every pane process; Herdr 0.9.5 keeps the pane ids,
mints new terminal ids and re-runs each Codex as `codex resume <session>`. A Codex TUI runs no hook until its first
turn, so an idle resumed session makes no C1 claim and its seat stays unresolved and unwoken. After shell continuity
the lane judges up to 16 unresolved seats per pass under a cursor (the C1 table row's scope; a keyed seat is left to
its key's owner). One `agent.get` read of the saved pane per seat: Herdr's kind and `agent_session` must equal a
listed binding's harness kind (`HarnessAdapter::host_agent_kind`, neutral default `None`: never eligible) and native
session. A mismatch (another kind or session) and a definitive refusal are not read again for 10 minutes, keyed by
(seat, generation, session); no agent or no session reported (a resume may still be starting) is read again after one
minute; a failed read and a not-ready refusal are retried next pass. Only hook-registered sessions are listed (a
`cooperative_top_level` binding, or one a previous restore opened): their next hook connects the restored binding, and
the adapters give it the content-free wake text (`authority::hook_registered`). The
decision is its own transaction after a fresh target read, under a daemon operation key per (seat, generation,
session), guarded as shell continuity is (the observation and structural proof current, the pane free, `ServiceBusy`
while reconciliation lags, the seat pinned at the judged generation, no kept claim on the target) and by the rest of
the row. It runs `rebind_unresolved_seat`, records the structural proof, releases the pane's hold, writes one
`allocation_decisions` row of kind `host_session_continuity` and enrolls one top-level binding for (seat, harness,
session) at the new generation and the pane's current terminal: provenance `host_session_continuity`, no fingerprint,
no `registered_at`, seeded from the ended binding's read positions (lineage), disconnected at once with reason
`host_session_restore`. That binding is a dormant wake target
(A4 *Wake*), so `p <= T` wakes the idle session and `p > T` does not; the seat stays unavailable and the binding
confers no receipt authority until the session's own lifecycle or turn check-in in the pane matches it (same seat,
harness and session) and connects it as an ordinary check-in, with no second binding. The session's own C1 claim at
that pane (a resume, a `same_session` event or a push-channel watch claim) and its push-channel watch registration
(`cooperative_mod_channel`, from inside the harness process) for that exact binding confirm the restore the same way:
the binding connects as a lifecycle reconnect, nothing moves and no seat history is written; another session's claim
there is refused as at any owned pane. An idle push-channel session has no turn, so its channel registration is what
connects it. A second restart before that turn ends the restored binding with it, and the binding still names the
session, so the next pass judges it again.

**Reversible retirement (ht-ma6i.3, ht-eu3v).** Every `Closed` retirement (same-incarnation close, closure proof,
restored-pane close, target absence, hc finality) is reversible: a keyed one until the service that owns the key acts,
a keyless one on the timed rules below. `begin_retirement_authored` is the one place that chooses; every operator
retire and `--replace`, and an unretired seat's finalization, stays final. A named seat is never `Closed`.
- *The fence is real.* The seat reads retired: `retired_at`, `retired_seq`, bindings ended `seat_retired`, offers and
  wake work cleared. A `reversible_retirements` row holds the job's inputs instead of a `retirements` row. With no job
  nothing is settled: memberships and intervals, requirement episodes, receipts and invitations stay as they are, and
  the existing read sites show them retired. A send to the seat is refused as retired. An agent exiting with its pane
  open is not a close: it writes no row, retires nothing and keeps the seat for a relaunch in that pane (B3).
- *Frozen.* What the seat owes is skipped by the due scans (overdue, soft poke, invitation due), so a frozen row
  neither warns nor fills a page. Its own outgoing requests keep their deadlines. It stays a live member for archival,
  and a recipient of warning-job materialization (joined member notices and affected-seat conditions) as well as its
  invitations' overdue and clear warnings, so they are there and settle normally on reattach (only the SQL triggers
  for departed ACK-request origins skip retired seats; Accepted limits).
- *Un-retire.* `UnretireSeat`, the key owner only (another author or no key row is `Unauthorized`; a seat that is not
  reversible is not found), makes the seat `unresolved` (reason `other`) with no target and no structural proof,
  clears `retired_at` and `retired_seq`, bumps its generation and opens a new unavailability episode. Each pending
  obligation's deadline moves forward by the time it spent frozen, `unretired_at - max(retired_at, created_at)` per
  un-retired episode, on every node: obligations present at the un-retire move then, and one that arrives later (a
  window message from a node that had not seen the retirement) moves when it is first written, from the seat's
  recorded windows. So the remaining time resumes. It never places the seat, opens a binding or changes a hold.
  Memberships and episodes were never released, so nothing is re-accepted.
- *Waiting.* The row reads `unretired` until the seat rebinds or retires. Such a seat has no pane to protect: it blocks
  no hold lift, is left out of repair guidance and `daemon health`, and the reconciliation plan never acts on it. A send
  to it succeeds with the ordinary unavailable warning.
- *Finalization.* `FinalizeRetirement` by the key owner, or the operator's `seat retire` on a seat with a row. A
  reversible seat gets the deferred job with the original cutover and evidence, and `retired_seq` advances to this
  decision, so the job also settles what a window fact wrote; an unretired seat takes an ordinary final retirement with
  reason `operator`, so it cannot go reversible again.
- *Timed rows (ht-eu3v).* A local `reversible` row whose seat holds no continuity key is timed. Its clocks are derived,
  never stored, so a row replayed from the own log, or a keyed seat whose key is gone, is timed too; a keyed row and a
  peer's row never are. They run from the cutover for the fence's own row, and from when the row was written for a row
  replayed from a fact (`timed_from`), so the rest of an own history being restored (a later `seat.unretired`) has a
  full window to arrive first. The deadline lane, at most 16 rows a pass, oldest first, expires a timed row's
  obligations 24 h after its base and then finalizes it 7 d after it, each in its own writer transaction; a
  finalization waits for its episode's expiry, so a daemon down past both clocks expires first. A row whose step fails
  is skipped (the own-history hold's retryable refusal silently, any other error logged) and retried on a later pass;
  it never fails the pass or the rows behind it.
- *Obligation expiry (ht-eu3v).* One writer transaction re-checks that the row is still timed, reversible, in its
  episode and unexpired (and no expiry of the episode is recorded), records the derived instant `cutover + 24 h` (not
  the lane's decision time, so every node and a re-authored copy agree) as `obligations_expired_at` and in
  `obligation_expiries`, settles as
  `recipient_retired` every obligation to the seat still pending and created by the expiry instant (ordinary
  invitations, never a service-required one, and ACK-required receipts, physical and logical), each with the overdue
  warning the retirement job writes, classified at the cutover, and authors `seat.obligations_expired` for a published
  seat. Memberships, membership intervals and requirement episodes stay. Every node applies the fact by the same rule to
  its own rows, whatever state the seat is in there, so arrival order and re-issue change nothing, and marks a home row
  expired; an obligation first written later with `created_at` at or before a recorded expiry, and that would otherwise
  be pending, settles at write, with no membership row and no attention. It gets no overdue warning there: warnings are
  written only by the obligation's authoring node, which holds its copy before any expiry fact reaches it and warns
  through the expiry rule itself. The seat stays reversible: a resurrect
  brings it back with its memberships, and what expired stays settled.
- *Window finalization (ht-eu3v).* At 7 d the timed row finalizes exactly as `FinalizeRetirement` does (the deferred
  job with the original cutover, `retired_seq` advanced, the ordinary `seat.retired`), recorded `window_finalize`. A
  service session may also finalize a keyless seat (`service_finalize` with `service:<author>`); a keyed one stays its
  owner's.
- *Resurrect (ht-eu3v).* `seat rebind --operator` and `ResurrectSeat` (C1 table) un-retire a `reversible` row and
  rebind it in one decision. A service's `replace` must name a bare NEW (no memberships) whose key, if any, is the
  service's own; the operator's is unrestricted (C3); for a published seat the un-retire authors `seat.unretired` as `UnretireSeat` does. A
  running agent on a replaced NEW stays served as NEW's retired binding on plain calls until its next lifecycle check-in
  (bindings disconnected `seat_retired` never reconnect on a plain call); nothing moves from NEW to OLD.
- *A final retirement releases the key.* The writer of a `retirements` row deletes the seat's key and its conflict rows
  in the same transaction, on every route, so the key can be reserved again.
- *Cross-node (ht-ma6i.7).* A published seat authors `seat.retired_reversible` at the fence and `seat.unretired` at
  un-retire; an unpublished seat authors nothing, and the restore-window hold refuses both as retryable. Finalization is
  the ordinary `seat.retired` with the original `retired_at`, so a peer of any version retires the seat for good. On a
  peer the first reads retired with a reversible row and no job, so the peer's sends, explicit ACK recipients and
  invitations to it are refused as retired and its due scans skip it; the second restores `remote`, shifts the peer's own
  copies of the seat's pending deadlines by the same per-obligation amount and deletes the row (a peer has no waiting
  state); `seat.retired` on a reversible row inserts the job with `retired_seq` advanced to that fact. Each fact acts
  only on the episode its `retired_at` names (two episodes in one millisecond: *Two episodes in one millisecond*,
  `## Accepted limits`), and `seat.retired_reversible` on a finally retired row is a no-op. Per episode the
  outcome does not depend on arrival order or re-issue (N7): a copy whose episode already took effect on this node is a
  no-op, judged from a mark on the journal row of the copy that took effect (the fence's own copy included), so an ended
  episode never runs again and a copy that changed nothing never guards it; a `seat.unretired` that arrives before its
  episode's `seat.retired_reversible` changes nothing and is kept in the journal, and that retire, when it lands,
  retires and un-retires the seat in one transaction with the one deadline shift. A local row replayed
  from the own log takes the fence's or un-retire's transition, with no key and no closure inputs. A message or
  invitation fact applied during the window, on the home node or a peer, writes `pending` with no terminal row or
  membership: the obligation stays frozen with the rest, resumes on un-retire and settles on finalization.

**Restored-pane retirement (ht-wpq4).** A seat that a new incarnation left unresolved (reason `other`) keeps a
saved target from the old one, which proves nothing (C2), so its absence is no closure under this rule (target
absence, below, is its own rule). What retires it here is structural, same-incarnation evidence about the pane the
current incarnation shows at that target:
- *Watch.* A reconciliation pass whose coherent publication shows terminal T at the seat's target A, while A is a
  member of the current recovery baseline with no release (held for repair, no seat has claimed it) and no other
  seat's structural proof or binding names T in this incarnation, records a durable watch (server, boot,
  incarnation, A, T, the seat's mapping generation). A watch of another incarnation or generation is void.
- *Closure.* A later coherent publication of the same boot and incarnation shows neither A nor T (a moved pane
  keeps T, see Moved panes, and is not a close).
- *No claim.* No kept continuity claim (C1) on that server, of any age, names the harness and native session of
  any of the seat's top-level bindings, and no other seat's structural proof or binding names T. Expired kept
  claims are pruned only after a pass that records the marker, so while a refusal holds it back an old row may be
  a live session's only claim; it blocks. A decided claim rebinds the seat and bumps its generation, which voids the
  watch.
- *Observed grace.* The daemon has observed the closure for 10 minutes of its own running time while the
  server's reconciliation marker names the current recovery boot and epoch (C1 claims are being decided): each
  absent pass adds the time since the previous one, at most 30 s, so a suspend, clock step, daemon downtime or a
  lagging marker adds at most one step.
Then, in one transaction against the active publication (A2), the seat retires through the same fence as a pane
close (`seat.retired` reason `closed`), its retirement records `closure_evidence = restored_pane_closed`, and
the restore holds lift once no unresolved seat of that server remains. The saved address only selects which pane
to watch; it is never the evidence. A seat whose target was not held when a pass saw it, or whose pane closed
before any pass of the incarnation saw it, is never retired this way; it waits for the operator or for target
absence, next.

**Target absence after a restart (G5, ht-ma6i.4).** An unresolved (reason `other`) seat with a saved target and no
current watch, on a Herdr host, stops waiting when its target stays gone. This is the one rule that decides on the
saved address itself, and only on its absence for an observed grace in the current recovery, never to place a seat:
- *Absent.* A coherent publication of the current recovery does not show the target, or shows it holding a pane
  that a live seat's structural proof (another seat, not retired) or open binding (another seat's, not ended) names
  in the current incarnation (that pane is the other seat's, so this seat's own is gone), with no watch to start (one is started first if the target is shown and held). Each such pass adds the time since the previous one, at most
  30 s, to a local `restored_target_absence` row keyed by (seat, server, boot, incarnation, target, seat generation);
  a row of another key is ignored and replaced.
- *Reset.* A publication that shows the target with a pane no other live seat names deletes the row and the watch rule above takes over; a watch that
  starts deletes it too. A later absence owes the full grace again. A pane named only by a retired seat's retained
  proof or an ended binding is neither watched (the watch rule withholds it) nor counted: the seat waits for its
  session's check-in or the operator.
- *Blocked.* A kept C1 claim on that server, of any age, for any of the seat's top-level sessions or carrying the
  seat's continuity key, or a reconciliation marker that does not name the current recovery boot and epoch, adds no
  time. The same kept-claim test guards the watch.
- *Retire.* At 10 observed minutes the seat retires in one transaction through the same fence as a pane close
  (`seat.retired` reason `closed`, reversible when it holds a continuity key), its retirement or reversible row
  recording `absence_evidence = restored_target_absent` with `closure_evidence` NULL, and the restore holds lift
  once no unresolved seat of that server remains.
Named and hc seats are outside it by host kind (no absence authority here; hc closes on the core's own finality),
and an `unretired` seat has no target.

A retirement of a published seat is also a `seat.retired` fact. Other nodes retire their remote copy of the seat
only on that fact from the seat's home node (a fact from any other origin is recorded `failed` and retires
nothing); they never retire a remote seat on their own evidence.
A replayed own `seat.retired` of a local row (a restore from the own log) takes the same transition as the fence: its
open bindings end `seat_retired`, their catch-ups are superseded, its offers and no-wake reports go, its wake work
resets, its generation and its server's lifecycle revision advance. Its `retirements` row is `replicated`, with no
closure evidence.

**Startup enrollment.** Installed Claude/Codex top-level `SessionStart` lifecycle hooks enroll
`HERDR_PANE_ID` through the same journaled ordinary canonical guarded seat resolver as `launch`.
It freshly reads the actual target and decides against A2: reuse its resolved seat, or allocate only
when ordinary resolution permits a genuinely new pane. An unresolved mapping, restore hold or collision
is never bypassed by creating, moving, rebinding or retiring a seat. A resumed session attempts C1
cooperative continuity first, even when the client's seat listing appears resolved. A registered
top-level lifecycle/turn event with a usable native session attempts C1 when that listing has no
resolved mapping; this is same-session recovery, not permission for a tool event to allocate.
Pending recovery, ambiguous matches and unusable recovery evidence stop enrollment. A confirmed no-match may proceed
only through ordinary guards; a resume without a usable native session cannot allocate a seat.
Recovery is pending for a claim only while the host's reconciliation marker lags and the pass could still change
its answer: the target has a resolved owner the pass may unresolve, or some local seat, resolved or unresolved, has a
binding that matches the C1 candidate predicate for the claim's harness and native session. A pass unresolves,
reconfirms, moves, carries or retires seats, but adds no binding, so a session no seat's binding names is a confirmed
no-match even while the marker lags (ht-kaw9): one seat whose transition the store keeps refusing must not keep every
new pane on the host unseated. Restore holds still apply to its ordinary enrollment.
A pass that completes past a persistently refused seat (C2) ends the lag: by then the pass cannot unresolve that seat,
so it adds no candidate for its sessions.
Resolution and check-in retain their separate durable operation journals: concurrent/replayed startup
and response loss cannot split a pane's role; an uncertain resolution remains explicitly retryable.
A historical resolution result is revalidated against the current pane mapping before check-in.
A Hermes CLI top-level `on_session_start` (platform `cli`, the bridge's `cli_session_start`
association) enrolls through the same resolver without a check-in or context offer; a qualified
top-level CLI `pre_llm_call` enrolls the same way only when the pane has no nonretired seat
(`Unowned`), then checks in in the same callback. Both meet the same guards; a held or unresolved
pane is refused.
Enrollment by a plain call records `cooperative_env_session` provenance on the binding. Receipt authority follows
A5 (a connected top-level binding of the seat, whatever its enrollment provenance); a receipt's own provenance comes
from the claim (A3), not from the binding's enrollment.
Subagent callbacks, `PreToolUse` and Current/compact checks never allocate; the exact installed event
registration must match the native payload before service or journal access.

**C3. Collisions resolve by abandonment, never by merge.** When a rebind finds its target owned by another
live seat, the refusal offers exactly two resolutions, each as ready argv:
- abandon the old seat: `ht human seat retire OLD --operator` (implemented);
- abandon the new role: `ht human seat rebind OLD --pane P --replace NEW --operator` (implemented), which retires NEW
  and rebinds OLD in one decision so the target cannot be claimed in between. NEW's pending obligations settle
  as recipient-retired; nothing moves from NEW to OLD.
- resurrect a closed seat (ht-eu3v): the same `seat rebind OLD --pane P [--replace NEW] --operator` accepts an OLD
  whose retirement is still reversible and un-retires it in the decision (*Reversible retirement*).

**C4. Availability ends only on evidence.** A joined seat stays available across a daemon restart when its
mapping is structurally reconfirmed; the open cooperative or operator binding carries forward to the new host epoch (implemented; a native binding re-registers instead, and a send before the first reconciliation pass assumes the carry rather than warning). A `managed_launch` binding is never availability, so it is not carried; it stays open and unregistered until a check-in replaces it. The bootstrap Send of an automatic handoff that launches its recipient is staged before the launch, so it raises no unavailable-recipient warning for that recipient (decided from the canonical registered handoff original, not from timing); the recipient's receipt keeps its honest availability and its send-time deadline (A6), so a launch that never checks in surfaces as an overdue warning, and every other send to the starting seat still warns (ht-fne2). Availability ends when the mapping becomes
unresolved, the seat retires, or the binding disconnects or ends. Availability is derived per binding: a seat is available while any open, connected, registered binding of it is confirmed by the effective observation, so the last connected binding disconnecting (for example on liveness evidence) opens the seat's unavailability episode, and a check-in on a connected binding closes it (a plain-call reconnect outside a check-in leaves the episode open until the binding's next check-in; derived availability follows liveness at once).
Herdr not answering (a timed-out or refused connection, a read that finishes past its budget) and a
daemon-side failure to stage a capture are missing evidence, not evidence of change: they write no host
invalidation, so seats, bindings and the published view stay **frozen** until Herdr answers (implemented,
ht-yms). Meanwhile anything that needs a live Herdr read (current-target resolution, continuity) is
refused as transient, and wake prompts and pokes are not attempted: the wake lane is frozen, with no reservation,
refusal record or Herdr call, until the observation lane's first answered capture kicks it (implemented,
ht-72q); store decisions that need no host read (sends, ACKs) proceed. Only
evidence invalidates: an incomplete enumeration, an unknown or new incarnation (C2), an incoherent capture.

**C5. Only producible evidence drives transitions.** The production Herdr adapter reports structure
(terminal, incarnation, generation) but not occupancy or current execution. Code paths that need an observed
empty shell or a verified execution do not exist in production and are removed, not kept as dead branches
(**required**, folded into the removal of the pre-cooperative verification layer). Consequence: an agent that
exits back to its shell stays bound until a check-in replaces it or its pane disappears.

## Attribution invariants

**A1. The caller is the pane's seat, cooperatively.** A command acts as the seat mapped to `HERDR_PANE_ID`
(never the focused pane), or as the seat named by an explicit selector. Any process running as the user can
act as any seat: a child agent, a script, another seat's agent writing the shared client directories. This is
in-contract (see Accepted limits).

*A1 addendum (two-family callers).* When the environment names both a Herdr pane
(`HERDR_PANE_ID`) and a herdr-core terminal (`HC_TERMINAL_ID` with `HC_TERMINAL_SOCKET`), the caller is
`Ambiguous` and the CLI or hook asks the daemon (`LocateCaller`) before anything binds. The daemon walks up
from the connection's peer pid (or the claim's liveness pid) and verifies a candidate only when its
host-reported root process (`target_root_process`: a Herdr pane's shell, an hc terminal's pid) is an ancestor;
the nearest ancestor root wins, whichever family owns it. A pane candidate asks only the Herdr hosts and a
terminal candidate only the core its socket names, attached on a miss. If nothing verifies (not an ancestor, host unreachable, daemon too old
to know the command), no seat binds and nothing falls back to a candidate: the CLI prints M4 (naming both
candidates and asking to unset the stale one) and hooks exit 0 with M4 on stderr and inject nothing. A
verified terminal acts as that Terminal site at every hop (a terminal is always (core socket, `tN`), never a bare
`tN`): the CLI decides once in `run` and the hook once in `run_admitted_hook_since`, after the routing flags (`--state-dir`, `--host-endpoint`) are known and against the daemon the command will use (the CLI parses first, so help and usage errors ask no daemon), each yielding one swapped env
or site that every later use takes (instance context, seat lookups, `me init`, the claim host, the turn edge),
with no ambient state; nothing binds to the pane the environment also named, and a refused hook reports no turn. `HC_TERMINAL_ID` without
`HC_TERMINAL_SOCKET` and no pane is refused with M17. Single-family callers are never verified: that would be
adversarial verification, which this policy does not add. The walk stops at a terminal-root wall: a process
whose `argv[0]` basename is `herdr-core` or `hc` (`host::hc::foreign_terminal_process_names`), because on
herdr-core's spawn path the core stays a descendant of the `hc` client and so of the pane shell, and a Herdr
pane root above the wall must not verify an agent inside an hc terminal; the hc candidate's own root sits
below the wall and is found first, so the wall changes no outcome for an hc caller. Every call walks afresh;
no verdict is cached. Accepted limits: (1) a process whose argv is unreadable
is not a wall; (2) a double-forked process, and a Codex in daemon mode (its process reparented away from the
terminal), has no ancestor root, so with two families it is unverifiable and refused, and with one family it
is accepted unverified; (3) a single-family stale environment (a `HERDR_PANE_ID` left in an hc terminal with
no `HC_TERMINAL_ID`, or the reverse) is accepted as that family, as A1 always did. The live run of Codex in a real core, with and without
`--no-daemon` (spike H-C1), is remaining evidence: only the fallback over fake process trees is tested.

**Invocation spelling.** Ordinary root commands act as agents. Person and local-operator
commands require immediate argv[1] `human`: `ht human me init [--operator]`,
`ht human send THREAD --body TEXT`, `ht human seat rebind ... --operator` and
`ht human config seat set|unset` (human-tier seat config, A5).
Put `--state-dir`, `--host-endpoint` and output flags after `human`. `--human` changes
output formatting only; relay, user-intent and delivery flags do not declare a person.
Root accountable actions refuse inferred Human contexts. The namespace records no new
provenance and confers no canonical authority. Subagents act under the scoped A4/A5 write
allowlist (sending into active seat-joined threads or their own `ds<10>` session pairs,
reopening their own archived `ds<10>`, ACKing strictly their own `Session(self)` receipts via
explicit `ack` or own text `inbox`, advancing their own cursors, and running `summary`, while
seat-wide governance fails with `top_level_required`); optional `--as <b_id>` fences any call to
an exact expected binding (`caller_mismatch` when the resolved canonical binding differs).

Retry classification reads the original validated frozen semantic and scope before
state creation, connection, completed presentation or cleanup. Retained person/operator
intents use `ht human retry REF`. A historical Agent intent remains Agent after a binding
change. Presentation may clone known command argv fields, but never changes the original
claim, operation key, digest, response bytes, cursor or rows, or rewrites peer text.

**A2. One canonical decision view.** Every accountable mutation is decided by the daemon, in its deciding
transaction, against:
- the daemon boot the client addressed: a request carrying a different expected boot is refused before
  dispatch (implemented);
- the seat being resolved, nonretired and not on a held target;
- the exact binding generation, harness, harness session and execution of the open binding;
- the effective host observation (published snapshot or newer current-target read) at the current host boot
  and epoch, never the raw per-target rows.

Client-local state (`contexts/`, `intents/`) only selects what to ask; it never authorizes. Agent claims come
from the harness environment (`cooperative_env_session`: `CLAUDE_CODE_SESSION_ID`, `CODEX_SESSION_ID`,
`HERMES_SESSION_ID`, `ANTIGRAVITY_CONVERSATION_ID` for the CLI; the payload's session id for hooks) with the harness process's liveness
fingerprint; the pane context journal remains a human-seat hint only, and an agent's own pending check-in
records there are replay machinery, never its identity.

**A3. Provenance values.** Exactly these, each with one meaning:

| Value | Where | Meaning |
|---|---|---|
| `cooperative_top_level` | bindings, receipts | The pane's top-level agent claimed the action through its hook-registered check-in. Prompted, not proven: a disobedient child is indistinguishable. |
| `cooperative_inbox_display` | receipt action observation | The selected connected writable agent binding's text `inbox` command fully wrote and flushed a bounded page before claiming that its listed complete owned messages were displayed (top-level settles owned `TopLevelOfSeat` and own `Session(self)` receipts per `binding_owns_receipt`; subagents settle strictly own `Session(self)` receipts, never seat receipts; A5). It is a cooperative output claim, not proof that the model consumed the text. The receipt retains the binding's observation provenance separately. JSON, machine, foreign-seat, `--include-seat-mail` seat-receipt rows, and other read commands do not make this claim. |
| `cooperative_mod_channel` | mod channel registrations only (process-local) | The pane's top-level session of a harness whose adapter declares a push delivery channel (today Claude, opencode through its herdr-threads plugin, and pi through its native extension), through that harness's bundled herdr-threads mod's (or plugin's) `watch` child, opened a delivery channel for its own binding. Channels are held per binding: every connected top-level binding of such a harness on a seat may hold one, and its deliveries, closes, grace and stall cooldown are that binding's alone. The daemon decides the registration against A2 (seat resolved and not held; the claim's key of seat, a harness that declares a push delivery channel, native session and no agent id names an open, connected, top-level binding of that harness (whatever its observation provenance); no stall cooldown for that binding; `mod_delivery` on). A subagent claim, an unknown session or a disconnected binding holds no channel, and a binding that disconnects or ends loses its channel. It grants nothing but receiving that binding's deliveries and making `cooperative_mod_delivery` claims through that binding. Never on bindings or receipts. |
| `cooperative_mod_delivery` | receipt action observation; lazy completion claim | The mod reported that a delivery path's predicate held (spec D6): for an ordinary message, that its full body entered the model's context through the mod (in the Claude mod, unified on `$.session.append`: a `$.session.append` of its frame that resolved without `deny`, either while busy inside a non-aborted main `tool.call` on an answered or errored result — returning `result` unchanged without `result.context`, arming `turns.wake` so the next main `turn.step` or `turn.start` that reads the stored row clears `turns.wake`, while a turn that ends without a following main `turn.step` leaves `turns.wake` armed for idle wake after any post-abort hold; accepted limit on older Claude Code builds that report `aborted: false` when Esc rejects a permission dialog: `tool.call` appends the row before `turn.complete` reveals the interrupt, so the row is durably stored once in the session JSONL and read once on the next turn or post-hold wake, never duplicated — or while idle, after which the mod submits the content-free wake prompt `wake up` (Claude Code supplies the plugin attribution; older mod records use `herdr-threads: wake up`), which carries no item; `watch ack --via context` applies only to older mod instances and the one-shot reload migration of a predecessor's legacy `turns.provisional` record, which adopts its own session's unrecorded IDs at load with ledger reason `predecessor_context`, arms `turns.wake` if unset and purges `provisional` from `$.state`; the `$.prompt.submit` wording applies only to a predecessor `turns.submitting` record written by an older mod instance: a submit that resolved without `drop`, or, after a plugin reload disposed the instance whose submit was still in flight, a main turn whose prompt carries the mod's frame naming the id, or the completion of the turn that was open when the successor loaded (the engine does not report the disposed instance's submit outcome)); for a lazy row, that it was appended to the transcript (`$.session.append` resolved without `deny`). When the append of an ordinary message resolved with the id of the row the engine stored, the mod reports it (`watch ack --via append --row <id>`) and the receipt's ACK observation records it as `row`: the mod's report of the stored transcript row, which an operator can look up in the session's transcript. The daemon checks only its form (1-128 ASCII letters, digits, `-`, `_`; `via = append`), not the transcript; it is part of the same cooperative claim, with no new provenance value. An append result without a row id still settles, with no `row` (lazy completions store no per-row source, so no row either). For opencode the plugin is the mod: the delivery path is the append alone, a `client.session.prompt` with `noReply` and one synthetic text part carrying the frame, into the bound session whether it is idle or running a turn (a running turn's next model step reads it); the claim is made only after the call returned the stored message, whose id (`data.info.id`) the ACK carries as `row`; a failed append, or one that returned no stored id, claims nothing. A waking item appended into a running turn sets a wake-pending mark that only a model step whose message list held the append clears (its assistant message names the append, or a later user message, as `parentID`; a step created after the append from a list read before it does not); if the session goes idle with the mark set (the turn ended on its final text, an interrupt or a rejected permission), the plugin submits the content-free wake `herdr-threads: wake up` with `client.session.promptAsync`, which carries no item, so the claimed item gets a turn. Receipt readers see `row` with the rest of the ACK observation, as they see its native session. The ACK is decided against the channel's own binding (the one the claim's key names) and the receipt records that binding as its ACK binding; the seat's receipt still settles once, so a second binding's ACK of the same id is `already_settled`. A cooperative delivery claim, not proof that the model read it. The receipt keeps the binding's observation provenance separately. A truncated item never carries it. |
| `cooperative_hook_delivery` | receipt action observation; lazy completion claim | The hook of a harness whose adapter declares hook-pull delivery (`agy`) reported that it found the id's frame header at the start of a line of a hook-injected step it decoded from that binding's own `transcriptPath`, after a `DeliveryPullV2` showed the id (spec delivery-policy DP5/DP6). The daemon decides it against A2 and additionally requires that it recorded the id as offered to that binding (the connected top-level binding, or subagent binding strictly for its own `Session(self)` receipts and own `ds<10>` threads, that the claim's key of seat, harness, native session and `agent_id` names, at its binding generation; A5) by a `DeliveryPullV2` (process-local offered ledger). A cooperative delivery claim, not proof that the model read it. The receipt keeps the binding's observation provenance separately. A truncated item never carries it. |
| `cooperative_hook_context` | receipt action observation and lazy completion claim | A standard native hook **of a harness whose adapter declares no hook-pull delivery** wrote and flushed output whose context carried the message's complete body, and the adapter reported that the output carries context (top-level for owned `TopLevelOfSeat` and own `Session(self)` receipts and lazy rows; subagent strictly for own `Session(self)` receipts and own `ds<10>` lazy rows on hook-context harnesses, never Pi `TurnStart` stdout; A5, A8). Claimed by `CompleteInboxDelivery.via = hook_context`; its exact receipt candidates, source and original caller claim are frozen into the accountable payload digest. Receipt observations preserve binding provenance separately. Lazy rows store no per-row source. Not proof that the harness ingested it or the model read it. A prefix never carries it. The daemon refuses this claim from a hook-pull binding. |
| `operator_human` | bindings, receipts | A person declared this pane human with `ht human me init` and acted from it. Best effort: refused where the system sees evidence of an agent, and always from an agent session, `--operator` included (A4). |
| `cooperative_continuity` | seat rebinds only | The seat was reattached because the same native harness session id matched (C1). Never on receipts. |
| `service_unretire` | seat history (`allocation_decisions`) only | The service that owns the seat's continuity key undid its reversible retirement. Records the row's closure target; places nothing. Never on receipts. |
| `service_finalize` | seat history (`allocation_decisions`) only | The service that owns the seat's continuity key made its reversible or unretired retirement final, or (ht-eu3v) any service session finalized a keyless one, recorded with `service:<author>`. An operator's finalization records `operator:local-user:<uid>` under `operator_retire` instead. Never on receipts. |
| `operator_unretire` | seat history (`allocation_decisions`) only | The operator un-retired a reversibly retired seat in a `seat rebind --operator` resurrect (ht-eu3v), with `operator:local-user:<uid>`; the rebind follows as `operator_rebind` in the same decision. Never on receipts. |
| `service_rebind` | seat history (`allocation_decisions`) only | A `service_session_v4` `ResurrectSeat` rebound the seat it un-retired (recorded `service_unretire` with `service:<author>` just before), with `service:<author>` (ht-eu3v); or, with no `service_unretire` before it, restored an unresolved restart-held seat onto its own saved pane (C1 *Service restore*, ht-0f0r), as the operator's rebind of an unresolved seat records `operator_rebind` alone. Its `replace` records NEW's final retirement as `operator_retire` with `service:<author>`. The decision runs under the session's decision guard, so a revoked or superseded session commits nothing, and it journals under the session's own operation scope. Never on receipts. |
| `window_finalize` | seat history (`allocation_decisions`) only | The deadline lane finalized a timed (keyless) reversible retirement 7 d after its close (ht-eu3v). No author. Never on receipts. |
| `structural_process_continuity` | seat rebinds only | The seat's top-level binding process (same fingerprint) was observed as, or in the session of, the shell Herdr reports for the pane, on that shell's controlling terminal, after a new incarnation (C1 process continuity, ht-hsyg). The reopened binding keeps its own `cooperative_top_level` provenance. Never on receipts. |
| `structural_shell_continuity` | seat rebinds only | The shell Herdr reports for the seat's saved target was observed to be the process the seat's fingerprint recorded (same pid and start stamp), leading its session on the recorded controlling terminal, after a new incarnation (C1 *Shell continuity*, ht-ma6i.1). No binding opens. Never on receipts. |
| `host_session_continuity` | seat rebinds; bindings | Herdr's agent record for the seat's saved pane named the harness kind and native session of the top-level binding the seat's latest unresolve ended, after a new incarnation (C1 *Host session continuity*, ht-iygh D1). On the binding the decision opens, disconnected (`host_session_restore`) with no fingerprint and no `registered_at`: it authorizes nothing but a wake prompt (a dormant wake target, A4 *Wake*) and confers no A5 receipt authority until the session's own check-in connects it, which rewrites it to that check-in's provenance. Never on receipts. |
| `cooperative_continuity_key` | seat rebinds only | The seat was reattached because its top-level claim presented the reserved continuity key bound to the seat (C1 *Continuity key*, ht-ma6i.2). The session need not match any binding. The reopened or enrolled binding keeps its own `cooperative_top_level` provenance. Never on receipts. |
| `operator:local-user:<uid>` | audit of administrative decisions | The local account made a repair or recovery decision. Never on receipts. Also covers `sync clone-cleared`, `wake clear-quarantine --yes` (eligible prior-boot quarantined `wake_intents`; operator asserts no prior-boot helper is still live), `pending-ops discard <REF...> --yes` (local abandonment of verified uncommitted noncompound `.intent` records after checking canonical daemon commit status via `operator.operation_status_v1`; fails closed when the daemon is unreachable or lacks the capability, refuses committed intents so `retry` replays stored output, and refuses compound handoffs/bootstraps in favour of `handoff recover` / `retry`), `host prune --yes` (which never prunes `kind = 'named'`, live/attached hosts in `HostIndex`, inconclusive-probe hosts, or rows referenced by durable seat/binding/continuity history, scopes dead-socket unseated session detachment to the selected filter, and deletes only ephemeral host-scoped cache rows in one `BEGIN IMMEDIATE` transaction before deleting the `herdr_hosts` row), and the other mutating sync, peer and legacy commands (`sync resync`, `peer add`, `peer forget`, `legacy purge`). |
| `replicated_from:<node_uuid>` | receipts, invitation answers (the accept and reject rows) and events applied from another node's fact (bindings never) | Applied as given from a fact authored and signed by node `<node_uuid>`; the authoring node's own provenance travels inside the fact. Never written for a locally authored fact. |
| `local_journal` | receipts, invitation answers and events materialized from an own old incarnation's entry with no staged local attribution | A wipe or restore pull-back re-applied this node's own earlier fact; the original binding is not known here. Never on bindings. |
| `direct_auto_join` | join observations and events of a 1:1 pair seat's auto-join only | The seat's home node joined it because its pair was created (main D7): in the creating transaction when the seat is local to the creator, else when its node applied the pair's `thread.direct` (N4). No binding acted; the derived event's `actor_seat` is the pair creator. Never on bindings or receipts; authorizes nothing (amended 2026-10-15, main v1 reconcile §2.2). |
| `managed_launch` | bindings only | Herdr's guarded `agent.start` in this pane was observed starting the harness; the agent has not checked in. Never on receipts; authorizes nothing but a wake prompt (an ordinary wake or a soft-deadline poke) to the bound harness. The daemon records it only after the launcher's host-correlated `ObservedStartup` (never on an unconfirmed start), on any seat, beside whatever bindings the seat already holds, decided against the effective observation (A2). It carries the liveness fingerprint (pid and start time, from host process info) of the one process Herdr reports in the pane's foreground besides its shell; with none or several observable, nothing is recorded. Its session and execution are `launch:` placeholders no caller claim can match, it has no `registered_at`, it keeps the seat generation, and it establishes no availability. Receipt deadlines start at send time independently of this binding. A host-guarded launch (herdr-core `terminal.run`) starts `internal launch-gate` instead of the harness: the shim blanks the leaked environment (the K5 list minus `HC_TERMINAL_ID`, `HC_TERMINAL_SOCKET`, `HC_SCOPE`, all `HERDR_*`, each adapter's session and pid variables, `child_scrub_vars`), sets the caller's config roots, waits a bounded time for the daemon to authorize its `(core, tN)` witness against the bootstrap `<compound>:<attempt>`, then `exec`s the harness. `exec` keeps the pid, so the record is the same single root-pid fingerprint of the terminal's process (two-phase launch); the shim decides nothing (the daemon authorizes against the canonical view, A2), and a refusal, a transport error or the deadline never execs the harness. |
| `peer_request:<node_uuid>` | launch and bootstrap audit of a peer-requested launch on the executing node only (`peer_requests`, bootstrap attempts) | The linked peer node `<node_uuid>`, on its authenticated direct link (N6) with cap `peer.launch.v1`, asked this node to launch an agent here; this node decided and executed it (N15). The requesting seat travels as a claim and is recorded as claimed, never as actor. Never on bindings (the launched agent's binding is `managed_launch`, then its own check-in), receipts, invitations, memberships or messages, and never replicated: it authorizes only that one launch. |
| `peer_handoff:<node_uuid>` | the target's audit of a remote handoff's three staged facts on the executing node only (`peer_requests.handoff_thread`, `handoff_message`, `handoff_prompt`, and the staging `daemon.log` line) | The linked peer node `<node_uuid>`, on its authenticated direct link (N6) with cap `peer.handoff.v1`, asked this node to launch an agent with a task message signed by that node (N15 *Remote handoff*); this node verified the sender block and staged the pair thread, the recipient's join and the signed message in one transaction. Never on bindings or receipts, and never replicated. |
| `cooperative_named_seat` | named-host observation (snapshot rows of the built-in named host) | The named host's enumeration is a store read of the live local seats with `host_id = named` (`NamedSeatSource::live_named`), and `observe_current_target(name)` reports every valid `SeatName` present (generation 1, terminal `named:<name>`, fixed per-node boot and incarnation `named-host:node=<uuid>`). It is cooperative: presence is what the store says, not host evidence. Its snapshot is complete and stamped with the host's fixed boot and incarnation (`CoherentVerified` by `stamp_fixed_structure`, see Named presence), but the host is `NonClosing`, so it authorizes no absence closure; the host is `NonClosing`, and reconcile plans no `BeginRetirement` and no `MarkUnresolved` for a named seat an enumeration does not show. It names the observation only: a binding's provenance stays the caller's. Also the named-continuity record (C1): the reattachment of an unresolved named seat by the resolve of its name is written to seat history as a `cooperative_continuity` decision whose `operator_label` is `cooperative_named_seat`. Never on bindings or receipts. Named presence (SA17): the observation lane publishes the named capture with the host's fixed boot/incarnation stamped by reconcile (so the store admits it; closure authority stays `NonClosing`), the publication gives each resolved named seat its structural proof so the C4 carry keeps live bindings available across a daemon restart, and the named host never arms `baseline_hold_unclaimed` or a recovery hold (one unresolved named row never silences the liveness of the others; a publication releases any open hold). A named seat goes offline only when its bindings end, then shows inactive, unavailable since T, with one `recipient_unavailable` per episode. |
| `cooperative_self_retire` | local `allocation_decisions.operator_label` (`cooperative_self_retire:<binding>`) of a self retirement only | A named seat's own top-level binding retired the seat with `seat retire --self` (`Command::SelfRetire`, a cooperative mutation: a declared subagent is refused). The daemon decides against A2: the seat is live, local and named (a pane or terminal seat is refused, M20), and no other top-level binding of the seat is connected unless `--force` (M18, which names the other bindings). It is scoped `self-retire:<seat>:<operation>` and checked before the live-seat precheck, so a replay returns the stored result. **Replicates as `RetireReason::Operator`:** the wire enum is closed (no `serde(other)`), so peers cannot tell a self retirement from an operator one; the distinction is node-local, in `seat inspect`'s allocation decisions. A same-user cooperative claim, not proof: anything that can act as the seat's binding can retire it. Never on bindings or receipts. |
| `cooperative_env_session` | binding claims | The CLI or a hook took the caller's session id from its harness environment or hook payload (`CLAUDE_CODE_SESSION_ID`; `CODEX_SESSION_ID` with `CODEX_THREAD_ID`; `HERMES_SESSION_ID`; and the session variable a registered adapter declares in its caller shape, today agy's `ANTIGRAVITY_CONVERSATION_ID` and opencode's plugin-set `HERDR_THREADS_OPENCODE_SESSION`, and pi's extension-set `HERDR_THREADS_PI_SESSION`), choosing the innermost harness among the caller's ancestors. Cooperative and prompted, not native attestation. Never on receipts. |
| `cooperative_env_child` | binding claims | The caller presented the strictly demoting cooperative `HERDR_THREADS_CHILD=1` environment marker (optionally with advisory `HERDR_THREADS_CHILD_LABEL`), classifying the binding as `role = 'subagent'` without triggering named-seat M7 `seat_name_in_use`. Ignored while an open `managed_launch` placeholder exists for the caller's harness and on subsequent calls from the top-level session that replaced it (tracked via `occupant_bindings.lineage_from`); evaluated after nested native subagents (`agent_id` present with an existing parent binding), which attach to their immediate parent with native provenance and fresh `label = None`; targeting `--parent` / same-seat `TopLevelOfSeat` on a seat with no open or historical non-human, non-placeholder top-level agent session fails with `no_top_level_parent`. Never promotes a child to `top_level` and never demotes an existing open `top_level` binding (`conflict`). Never on receipts. |
| `cooperative_hook_agent` | binding claims | herdr-threads' own Claude PreToolUse hook inserted `--agent-id=<agent_id>` into a recognized `herdr-threads`/`ht` command (including heredocs and shell control keywords), attributing the call to that subagent; unrewritable direct shapes (`eval`, `bash -c`, `$(...)`, quoted/path-qualified binaries) fail closed (deny) in Claude subagent PreToolUse. Indirect wrapper scripts without `--as <b_id>` stay an accepted cooperative limit. Never on receipts. |
| `liveness_process_exit` | binding disconnections only | The binding's fingerprinted process (pid and start time) no longer exists, or the pid now has a different start time. Structural evidence; it disconnects the binding and never ends it, moves a seat or merges seats. |
| `liveness_end_event` | binding disconnections only | The harness reported an end event for this session (Codex SessionEnd/SubagentStop, Claude SubagentStop, Hermes `on_session_finalize`/`subagent_stop`; never Hermes `on_session_end`, which fires after every turn). The hook sends a `BindingEvent` for the pane's seat; the daemon disconnects the named binding (a top-level session end also disconnects the subagents attached to it; a subagent's own `SessionEnd` disconnects only itself, never its parent root or siblings) and never ends it, moves a seat or merges seats. An unknown or already disconnected binding is a no-op. A `BindingEvent` is not an accountable seat write, so a subagent claim may report one; a subagent start enrolls only the subagent binding (the parent first, if needed). |
| `canonical_binding_composer` | archival sample association only | The daemon associated a fresh registered-parser composer read with an already registered cooperative top-level binding after exact canonical binding, structural, activity and timing validation. The harness/session/execution in the association come from that binding; the host does not attest occupancy or current execution. This value authorizes no seat, binding, membership, receipt or invitation transition. |
| `daemon_lifecycle` | automatic archive events only | The daemon applied the configured quiet-channel lifecycle policy after complete canonical validation. No actor seat, binding or receipt claim; no membership or continuity change. |
| `legacy_local_journal_hint` | handoff archival vetoes only | A bounded read-only scan found a pending compound in this instance's intents directory. It can only prevent automatic archival; it authorizes no action and claims no native execution. |
| `derived_summary` | summary blocks only | The block was written by an agent acting for the seat (the top-level agent or a child summary worker, which the CLI cannot tell apart) under the seat's claim, with the model it declared. Never on receipts, never delivery, and never authority for any state change other than storing that block. Submission validation bounds what a block can claim. |

**Recorded message claims.** `messages.author_role` (`human`, `agent`, `service`) and `messages.relays_user`
are claims recorded at send time in the deciding transaction: `author_role` is `service` for a programmatic
sender, otherwise it comes from the sender's open binding (a `human` harness binding, i.e.
`operator_human`, gives `human`; any other binding gives `agent`); a sender with no open binding and seat-less
system events record none. Messages written before the
summary migration carry a **backfilled** role (`author_role_backfilled = 1`) derived from the sender's binding
covering the message's decision time, and none (read as `agent`) where no binding covers it. `relays_user` is
set by `send --relays-user`; like everything an agent sends it is a cooperative claim (A1); service sends
record 0 and pre-migration rows are 0. Neither field authorizes anything; together they only rank a message as
*priority* for summaries and for the catch-up hold bypass. Agent behaviour is separate: the skill tells a receiving agent to
act on a statement attributed to the human user (by these markers or plainly in the text) as the user's own words,
and a sender to make that attribution only for what its own user explicitly said in its session (A1, cooperative).

**Replicated message claims.** New `message.sent` facts carry the frozen send-time
`author_role`; receivers use it, including an explicit human role on a relay, without
consulting node-local bindings. Binding IDs remain local and remote observations retain
`replicated_from:<node_uuid>` (own-history uses `local_journal`); this adds no provenance.
Legacy v2.0.0 facts omitted the role. Without staged local attribution, apply/replay marks
`author_role_backfilled = 1`: a relay is backfilled as agent; classified intent without
relay implies human under the original send eligibility rule; otherwise the role stays
unknown. Accepted limit: a legacy human relay loses its human marker, since its role
cannot be proved from that fact. No ambiguous relay gains a human marker. Existing failed
entries can be applied with `sync unapplied replay`; their signed facts are unchanged.
Schema 2 permits a newly inserted backfilled row only for an ordinary native-seat
message with no sender binding or service author and an existing `replicated_from`
observation matching its origin, or `local_journal`. Current local sends still cannot
claim backfill; programmatic senders still cannot relay user input.

**Recorded human intent.** Optional `messages.user_intent` (`query`, `request`, `rule`) is a
cooperative send-time claim under the existing caller provenance, independently of author role and
`relays_user`. The daemon decides eligibility against the canonical send-time binding: ordinary Human
may classify with or without relay, ordinary Agent needs relay; services and system events cannot
classify. Missing intent remains unclassified, including every historical message; there is no
historical inference, body parsing or adversarial verification. Intent changes neither attention
priority nor receipt attribution, and grants no permission or authority.

Under `derived_summary`, classified query/request sources are deterministic open work and rules are
active constraints within their thread. Workers compare supplied live sources (including earlier
unstored chunks) with current chunk messages. Query/request resolution cites a later answer/completion
or explicit human/relayed cancellation/withdrawal/replacement; an agent can report an answer or
completion, but cannot unilaterally withdraw a human question. A replacement question has its own
source. Partial answers, promises, silence and ACKs are insufficient completion evidence. Rules can
only be superseded by later ordinary human/relayed input with `rule_change: withdrawn|replaced` and an
exact nonempty quote; compliant behavior does not end a rule. The worker judges semantic closure and
the daemon validates structure, status and citation evidence, under the existing `derived_summary`
provenance. Unclassified sources retain legacy Done/Superseded behavior without being labeled rules.
No send or inbox operation automatically resolves this work, no classified source is duplicated as
model open work, and summary closure never changes receipt state or installs global instructions.

**A4. Binding-kind transitions.**
- *Binding transitions (ht-54r.3)*, decided by the daemon against the canonical view (A2):
  enrollment adds a binding for an unknown (seat, harness, session, agent id) and never ends another one,
  idempotently per key; a lifecycle check-in reconnects and re-registers the session's own binding in place;
  a plain call touches its binding and refreshes its fingerprint, and reconnects it only when that binding is
  open, on a resolved seat, disconnected for `liveness_process_exit` or `migrated`, the call carries a liveness
  fingerprint and no connected lifecycle-claimed top-level binding (a `managed_launch` placeholder does not
  count) of the same instance and harness (and seat, for a process that spans seats; see same-process
  supersede below) already holds that fingerprint (spec §3). A binding disconnected `superseded`, `liveness_end_event`, `seat_retired`,
  `seat_unresolved`, `seat_rebound` or `replaced` never reconnects on a plain call: the call is served as that binding
  (attribution and cursor) and its liveness is unchanged, so a stale caller never flaps it. A plain reconnect records the call's fingerprint and keeps the binding's lifecycle claim
  time, placement, provenance and cursors; it runs no enroll hook, so it never supersedes, never replaces a
  placeholder and never fast-forwards; a session unresolved with its seat and seen again after the seat is rebound reopens
  its own binding (ended only as `seat_unresolved`; cursors kept), while a binding ended any other way is
  never reopened; a subagent claim attaches a `subagent` binding to its parent (enrolling the parent first
  when it is unknown), attachment only; a session id seen on another seat gets a new binding on that seat and
  nothing moves or merges (cross-pane resume). Lineage (copy-before-supersede of a predecessor's cursors) is
  specified under *Lineage* below (ht-54r.20, ht-54r.17). A person and an agent still never hold a seat
  together and the first agent lifecycle check-in replaces `managed_launch` (both below, ended as
  `replaced`, through the enroll-hook registry and the one disconnect transition; ht-54r.4). A plain human call never enrolls a binding. Re-adoption (ht-54r.24) is the plain reconnect of a V32-migrated binding (`migrated`, disconnected for reason `migrated`); it also refreshes the placement and seeds its cursors (`Readopt`), and happens on any agent call whose claim matches its stored session exactly (the key the migration kept), unless a connected lifecycle-claimed binding already holds the call's fingerprint (then the row stays `migrated`); a claim with another session enrolls its own binding and nothing is matched by heuristic.
- *Child execution identity and legacy compatibility (ht-36fl)*: native child events with an
  agent id derive execution from (instance, harness, parent native session, agent id), as do
  that child's own reads. A parent-carried registration of a separate child session instead
  derives execution from (instance, harness, child native session, no agent id), matching the
  child's real CLI claim; the registered binding retains its child agent id and parent link.
  Enrolling an unknown parent from a child claim derives the parent's own execution separately.
  Lifecycle execution collisions still refuse unrelated bindings. Accepted compatibility limit:
  a top-level lifecycle claim using its deterministic session execution may coexist with a
  legacy subagent row carrying that same execution only when the canonical row has a nonempty
  agent id, the same seat and harness, the adapter's ordinary child provenance, and an exact
  parent link to a top-level row with that claim's seat, harness, native session, empty agent id
  and execution. The child's native session must equal the parent's, or, for an adapter that
  registers separate child sessions, equal its own agent id. This recognizes the persisted
  2.0.3 child-start shape, including disconnected or ended history, without rewriting it.
  No binding id, parent link, cursor, membership, receipt, history, provenance or operation
  record changes through this compatibility check. It confers no lifecycle qualification on
  plain calls; only a genuine lifecycle check-in can refresh the parent's lifecycle provenance.
- *Binding liveness (ht-54r.10)*: a binding is connected or disconnected. Disconnection never ends a
  binding, moves a seat or merges seats, and every disconnect (end event, process exit, pane close,
  supersede, seat retirement or unresolve) goes through the one `store::bindings::disconnect`
  transition, which records the reason (`liveness_process_exit`, `liveness_end_event`, `seat_retired`,
  `seat_unresolved`, `seat_rebound`, `superseded`, plus `replaced` and `migrated`) and runs the registered side-effect
  hooks. A binding (re)connects on enrollment, on a lifecycle check-in, or on a plain call
  carrying its fingerprint after it was disconnected because its process exited or by migration
  (re-adoption), unless a connected lifecycle-claimed binding already holds that process. A binding
  disconnected as superseded, by an end event, by seat retirement or unresolve stays disconnected on a
  plain call: the call is served as that binding (attribution and cursor), and its liveness is unchanged,
  so a stale caller never flaps. Same-process supersede: an enrollment by a lifecycle check-in, or a lifecycle check-in, of a
  non-concurrent top-level binding disconnects every other connected non-concurrent top-level binding of the same instance and harness with the same
  process fingerprint (pid and start time), and of the same seat when the harness's adapter declares that
  one process hosts the sessions of several seats (`BindingPolicy::process_spans_seats`, today Hermes'
  shared gateway): there a shared process across seats is no evidence of replacement. This is structural evidence, not a heuristic (a reused pid
  has a different start time and never matches); the most recent claimer wins, so switching back to an
  older session in the same process disconnects the one just left. A plain call never supersedes: a
  binding enrolled by a plain call (provenance `cooperative_env_session`, recorded honestly and never
  rewritten by a later tool-boundary check-in) never supersedes; in the liveness worker's same-process
  rule it ranks below every lifecycle-claimed binding of that process (it can lose, never win; this
  includes a V32-migrated binding re-adopted by a plain call), a `managed_launch` placeholder ranks the
  same way (it is no session: it can lose, never win), and a group with no lifecycle-claimed session is
  left as it is, so a delegate child's early CLI call never disconnects its parent and a placeholder never
  disconnects the session of its process. When `subagent_start`
  registers a child session, the child's connected top-level plain-call row on that seat is disconnected
  `superseded` (the registered subagent binding replaces it), so the child acts as a `subagent` binding from then on.
  Subagents never supersede and are never superseded, and a supersede-induced disconnect never triggers
  fast-forward. A superseded binding never reconnects on a plain call.
  A lineage successor
  supersedes its predecessor only after copying its cursors (except the plain-first late link, see
  *Lineage*). A seat is active while any open binding is
  connected, or while its open human binding sits on a resolved seat.
- *Single live writable occupant, child-harness attribution, and `HERDR_THREADS_CHILD=1` (Option C, ht-2x2x; session messaging, ht-aulh; named seats D19, SA16)*:
  when an enrolling, reconnecting, or write claim reaches the daemon, daemon A2 classifies occupancy
  against canonical `occupant_bindings` and its own live process table (plus the strictly demoting
  cooperative `HERDR_THREADS_CHILD=1` marker recorded as `cooperative_env_child`, which never
  promotes a child to `top_level`, is ignored both while an open `managed_launch` placeholder exists
  for the caller's harness and on subsequent calls from the top-level session that replaced it via
  `occupant_bindings.lineage_from`, runs after nested native subagents whose `agent_id` resolves an
  existing parent binding attach to that parent with native provenance and `label = None`, and
  bypasses named-seat M7 while unmarked unrelated live processes still fail M7):
  1. **Rule 1 — Live writable holder (any local seat).** Query other open, connected, writable,
     non-concurrent `top_level` bindings of the seat (`readonly = 0`, `concurrent_session = 0`,
     not `managed_launch`), skipping harnesses declaring `BindingPolicy::process_spans_seats` (today
     Hermes' shared gateway) **on unnamed panes only when the caller is not a direct descendant of
     that holder** (`caller_ancestors.contains(&holder.pid)` still classifies direct descendants
     as `role = 'subagent'` on both unnamed panes and named seats), dead or PID-reused holders
     (`LivenessFingerprint::is_alive`), and same-process calls (`holder.pid == caller.pid &&
     holder.start == caller.start`, preserving `/clear`, `/resume`, Codex `/side`, and Pi `/fork`).
     - On an **unnamed pane or `hc` terminal seat**, any distinct live process (descendants,
       siblings, `Setsid`-reparented children, or distinct-PID forks such as `codex exec fork`) is
       classified as a child subagent (`role = 'subagent'`, `parent_binding = holder`), never
       `top_level`. Sequential switches remain `top_level` once the prior holder exits.
     - On a **named seat** (`seats.name` set), a descendant of the live holder
       (`caller_ancestors.contains(&holder.pid)`) is classified as a child subagent
       (`role = 'subagent'`, `parent_binding = holder`), an ancestor of the holder is admitted, and
       an unrelated live process is refused with `seat_name_in_use` (M7, `herdr-threads: seat <name>
       is held by live pid <pid>; use another name`; rollback keeps SA7 single-holder atomicity).
       `process_spans_seats` does not waive the named-seat live-holder guard.
  2. **Rule 2 — Env-free `/proc` outer-harness walk (unoccupied pane/`hc` seats only).** On an
     unnamed pane or `hc` seat, the daemon walks ancestors strictly above `caller.pid` using
     `caller_env::classify(record, None)` (zero env reads), skipping a contiguous prefix of
     immediate same-harness launcher wrappers whose `argv[0]` basename differs (e.g.
     `node .../codex.js -> codex`) and stopping at PID 1 or a terminal-root wall (`herdr`,
     `herdr-server`, `herdr-core`, `hc`, `tmux`). Any registered outer harness above the caller
     classifies it as `role = 'subagent'` (`parent_binding = NULL`). Unoccupied named seats skip
     Rules 2 and 3 so headless named seats retain top-level enrollment.
  3. **Rule 3 — Non-interactive invocation (unoccupied pane/`hc` seats only).** When the caller's
     process argv matches its adapter's declared `CallerEnvShape::non_interactive` predicate
     (`codex exec`/`e`/`review`/`app-server`/`exec-server`, `claude -p`/`--print`/`--bg`/`--background`,
     `agy -p`/`--print`/`--prompt`/`--output-format`/`--input-format`/`--json-schema`/`--print-timeout`/`acp`,
     `opencode run`/`serve`/`acp`, `pi -p`/`--print`/`--mode json|rpc`,
     `hermes -z`/`--oneshot`/`acp`) and the seat has no open `managed_launch` placeholder for that
     harness, daemon A2 classifies it as `role = 'subagent'` (`parent_binding = NULL`). For `agy`,
     a standalone non-interactive process lacking `presence/<conv>.lock` and confirmed absent from
     `brain/<parent>` subagent listings passes through as a standalone session so Rules 1–3 classify
     it canonically (`subagent` on panes, `top_level` on unoccupied named seats); interactive `agy`
     without witnesses remains fail-closed (`Unattributable`).
  3b. **Ambient workflow child fallback (`ht-e1b7`, `SUPER_WF_PARENT` / `SUPER_WF_HANDLE`).**
     Evaluated strictly after Rules 1–3 (and never overriding an open `managed_launch` placeholder or
     a `managed_launch`-originated `lineage_from` binding, an already-connected `top_level` binding,
     or a nested native subagent whose `resolve_parent` matches): when `CallerClaim.workflow_child`
     is true (valid `SUPER_WF_PARENT=<harness>:<parent>`, neither `HERDR_THREADS_CHILD=0` nor
     `HERDR_THREADS_SEAT_NAME == valid SUPER_WF_HANDLE`), daemon A2 demotes named-holder M7
     (`NamedSeatInUse`), detached workers under Hermes `process_spans_seats`, unoccupied named
     coordinator seats, and unrecognized custom wrappers to `role = 'subagent'` with
     `cooperative_env_session` provenance and optional `parent_binding` set to the seat's unique
     connected primary top-level agent binding (if any). Ordinary occupied Herdr/`hc` seats remain
     classified by native Rule 1 (`cooperative_env_session`); explicit `HERDR_THREADS_CHILD=1`
     retains `cooperative_env_child`; qualifying contexts (`child_hint || workflow_child`) suppress
     `HERDR_THREADS_CONTINUITY_KEY`, decline C1 reattachment, and adopt validated `SUPER_WF_HANDLE`
     as `child_label` only when `HERDR_THREADS_CHILD_LABEL` is absent. `SUPER_WF_CLAIM` is never
     read, logged, stored, or exposed.
  4. **Enforce scoped subagent write allowlist, session-scoped receipts, realtime delivery, and lifecycle boundaries (`ht-aulh`).**
     - Seat-wide governance writes (`CheckIn`, `Join`, `Leave`, `Accept`, `Reject`, `AcceptRequired`,
       `Invite`, `CreateThread`, `SetTopic`, `SetThreadName`, `Archive`, `Reopen` of non-`ds<10>`
       threads, `SetNudgeThreshold`/`SetWakeOn`, `SetSeatConfig`/`UnsetSeatConfig`, `SelfRetire`,
       `handoff`, `watch`, `human *`, `send --relays-user`/`--user-intent`) by a `subagent` binding
       fail with `top_level_required` and roll back.
     - Writable `subagent` bindings may send into active seat-joined threads or their own `ds<10>`
       session-pair 1:1 threads (`EnsureSessionDirectThread`, zero `memberships` rows), ACK strictly
       their own `Session(self)` receipts (`target_binding_id = caller.binding_id`; foreign-only
       explicit ACK batches fail atomically with `receipt_wrong_session` before any writes), reopen
       their own archived `ds<10>` threads while both endpoints are live, and execute `summary` jobs.
     - By default (D-2), subagent hooks and default text `inbox` push only the child's own
       `Session(self)` receipts and unread messages in its own `ds<10>` threads (general seat mail
       is on-demand via `read` / `inbox --include-seat-mail` and never auto-ACKs parent receipts).
       Hook-context harnesses (Codex, Claude, Hermes) auto-ACK own `Session(self)` receipts via
       `CompleteInboxDelivery(via: HookContext)` after stdout flush; `agy` children confirm own
       `Session(self)` receipts via `DeliveryPullV2` + child `transcriptPath` verification +
       `DeliveryConfirm` (including on child `Stop` hooks, with `PresentationConsumer::Hook`
       deciding subagent scope from the canonical binding row); `opencode` children settle only after confirmed non-disposed synthetic
       injection; Pi children never auto-ACK from `TurnStart` stdout and use explicit `ack` or text
       `inbox`. Child-only obligations, child-targeted overdue receipt conditions (as `affected_seat_id`
       on the parent seat; senders still receive their own overdue warnings), and child-authored overdue warnings never wake the parent
       seat at any threshold (`T = -1..9`), and `AwaitingReceipt` skips all subagent calls.
     - Unparented declared subagents (`claim.is_subagent()` when `resolve_parent` is `None`) go
       through the same occupancy classification and never auto-enroll a stray `top_level` parent
       row on an occupied, nested, or non-interactive pane. Targeting `--parent` or same-seat
       `TopLevelOfSeat` on a seat with no open or historical non-human, non-`managed_launch`
       top-level agent session fails with `no_top_level_parent`. A `managed_launch`-launched
       top-level session records the replaced placeholder in `occupant_bindings.lineage_from` so
       subsequent calls and 1:1 `direct_send` routing retain top-level `d<10>` precedence over any
       inherited `HERDR_THREADS_CHILD=1`.
     - Child/subagent hooks never flip top-level `TurnState`, never receive `TurnEndDue`
       continuations (which require a connected `top_level` binding), never record top-level wake
       receipt contact on refused or subagent calls, never shift parent/top-level cursor seeds
       (`read_cursors` filters `role = 'top_level'`), and never claim an unresolved pane via
       `ContinuityCheckIn` `pane_continuity`. A standalone child-harness `role = 'subagent'` binding
       (`agent_id = ''`) disconnects with `liveness_end_event` on its `SessionEnd` (self-only);
       when a new process (`claim.liveness != existing.fingerprint`) later resumes the same native
       session on a resolved seat, it reconnects without requiring top-level `CheckIn` (same-PID
       late calls and `Superseded`/retired/unresolved rows stay disconnected) and refreshes
       `occupant_bindings.label` to the newly presented `HERDR_THREADS_CHILD_LABEL` (clearing a
       stale label if the new process omits one).
     - `herdr-threads` never resumes a stopped child for a receipt: sends targeting an already
       disconnected/ended child (by `b<tag><8>`, `<HANDLE>`, or `<SEAT>/<HANDLE>`) are refused
       (`session_disconnected`, naming the parent seat); in-flight receipts whose child stops before
       ACKing keep their ordinary missed-ACK deadline and sender overdue notification
       (`wake=no_wake`). Delivery to live child sessions occurs only at hook boundaries, never while
       a tool call is executing.
     - **Accepted limit (A1):** once subagents can write, an indirect Claude subagent wrapper script
       that invokes `herdr-threads`/`ht` without `--as <b_id>` outside the PreToolUse Bash rewriter
       remains cooperatively attributed to the parent session; direct heredocs, shell control
       keywords, and unrewritable shapes (`eval`, `bash -c`, `$(...)`, quoted/path binaries) are
       closed by the rewriter and fail-closed PreToolUse deny.
  Admitted beside a live holder: the same process (same pid and start, e.g. `/clear`, `/resume`,
  same-PID Codex `/side` and Pi `/fork`), `readonly` bindings (D3), `managed_launch` placeholders,
  and human claims (governed by human exclusivity). A call by an already-connected `top_level`
  binding is a touch, never re-judged; an existing `subagent` binding never promotes to `top_level`.
  The guard is cooperative same-user consistency, not adversarial verification (see Accepted limits).
- *Named CLI caller and handoff (named seats, N5-cli)*: a seat-acting CLI call under a name (no pane, no
  `--cooperative-*` flag: M14) resolves the seat at the reserved named-host locator through the journaled
  `ResolveSeat` every time (the hook's request, tmux hint included), so the daemon's M6 and M7 guards run on
  that path and a repeat call binds the same seat; the first call that allocates it prints M8 on stderr
  once. Harness and role come from the harness session in the environment, else from the context a hook
  saved for (reserved locator, seat); a caller with neither is refused with M15 and nothing is created.
  Reads (`inbox --json|--machine|--seat`, `seat list`, `thread show`) create nothing. A named caller's
  automatic or explicit handoff into a Herdr pane freezes the reserved locator as the claim host and the
  Herdr endpoint, resolved at that call only, as the namespace host: the seat acts through the named host,
  the launch runs on the namespace's host, and neither is inferred from the other. A claim may differ from
  the namespace host only when it sits at the reserved locator (`HostLocator::fronts_namespace`); every other
  claim must still equal it. The recipient's seat is resolved on the Herdr host. The claim host identifies the
  caller and is never dialled or sent as a Herdr server: every path that addresses a Herdr server or pane from a
  non-Pane site (a named seat's pane forms, `launch`, `launch --new-tab`, handoff, invite and
  `seat resolve --pane`) takes the endpoint from the one shared point (`InstanceInputs::herdr_endpoint`), which
  ignores a non-Pane site's selected host; a lone Terminal site's claim host is a core socket, so its `me init`
  reads no pane agent. With no Herdr host reachable the command refuses with M21 naming the pane.
- *Inherited-name refusal (named seats, D1, SA2, N4-inherit)*: a named resolve whose caller also carries
  a Herdr pane (`ResolveSeat.locator_hint`, the pane id beside `HERDR_THREADS_SEAT_NAME`) is checked
  against the environment of the server that owns the pane: the daemon reads the pid the host answers
  as `server_process()` (NativeCli: the Herdr socket's kernel peer pid; `/proc/<pid>/environ` on Linux,
  `KERN_PROCARGS2` on macOS, same user only), and when that environment carries the same name it refuses
  with `inherited_seat_name` (M6, `herdr-threads: HERDR_THREADS_SEAT_NAME=<name> inherited from the Herdr
  server; use another name per command or restart the server without it`) before anything is allocated
  or bound, and never falls back to the pane. Accepted limits: the check compares the name only, so a
  caller that sets the server's own name per command is refused too (the name is the server's role;
  only a different name, or a server restarted without the variable, binds); a server with no pid, an
  unreadable environment (another user, a gone pid, an unsupported platform) or a pane no host answers
  for skips the check, which leaves only observability (D1 limit); and the hint is the caller's
  claim, not verification, so a caller that omits it is not checked (cooperative model). A named
  caller sends every candidate it has, the pane id and `<core socket>:<tN>`; each is checked, and the
  core a terminal candidate names is attached for the check (one that cannot be attached skips it).
  The hc host answers `server_process()` with the peer pid of its core socket (the
  `herdr-core serve` process, from the connection's `LocalEndpointWitness`), the same environ read
  applies, and M6 then names `herdr-core` in place of `Herdr` (same 129 bytes plus name and label).
- *Second-locator notice (named seats, N4-hint, M9)*: a named resolve that carries `ResolveSeat.locator_hint`
  records it on the seat's open top-level binding that has none (`occupant_bindings.locator_hint`; when
  no such binding exists yet nothing is recorded and a later command's resolve records it). When the hint
  is on no earlier row of the seat (ended rows included) while another distinct hint is, the resolve answers
  M9 (`herdr-threads: seat <name> now bound from <loc1> and <loc2>`, 41 bytes + fields). The decision reads
  only the persisted rows, so it fires once per (seat, locator), also across daemon restarts. `seat inspect`
  lists each binding with its hint. `locator_hint` is a hint, never authority: only M9, M10 and `seat inspect`
  read it (and `occupant_bindings.locator_host`, below, M10 alone), and it never selects, binds, moves or ends a
  seat. M10 (pane-form allocation refused for a pane a named seat's binding hinted) needs a connected
  top-level binding of a live named seat, so a named process that exited stops refusing once liveness
  disconnects it (its binding never ends, so the pane would otherwise stay refused until the seat retires). It
  compares host plus target: a Herdr pane's hint is the bare pane id and its server is
  `occupant_bindings.locator_host` (the caller's `HERDR_SOCKET_PATH`, a canonical parent plus file name,
  sent as a `pane-host=` part of the wire hint and stored only when it parses as a locator), compared with the
  allocation's host endpoint; a herdr-core terminal's hint is `<socket stem>:<tN>`, built from the
  allocation's host endpoint, so `t1` of another core never matches. Accepted limits: a pane hint with no
  reported server (a binding marked before `locator_host`, or a caller with no `HERDR_SOCKET_PATH`) matches
  that pane id on every Herdr host, and hints store the socket's file stem, so two cores with one stem share
  the form; the outcome of each is M10 naming a live seat, never a wrong bind. It is the caller's claim, so the attribution
  of a hint to a binding is best effort (it lands on the newest unmarked open binding); the tmux hint is a
  separate field held in daemon memory and is never recorded here.
- *Independent lifecycle forks (ht-i9a7)*: neutral `EventKind::Fork` maps to a
  journaled `CheckInMode::Fork` with the same expected-generation and exact execution
  checks as an ordinary lifecycle. The adapter maps only its native independent-start
  event to it (Codex `SessionStart source=fork`); no parent identity, agent id, continuity
  hint or client file supplies that authority. Only a top-level non-human agent qualifies.
  The binding keeps `cooperative_top_level` provenance and persists `concurrent_session=1`
  (node schema delta 3); older bindings default to 0. An independent fork is excluded
  from both sides of same-process supersession: its enrollment, later lifecycle resumes
  and liveness sweeps neither disconnect its source/siblings nor disconnect it for their
  claims. A genuine Current/turn-start remains Current and never reclaims or supersedes.
  Ordinary startup, clear, resume and Hermes successor-lineage semantics remain unchanged
  among non-concurrent bindings. A fork has its own session-derived execution and Fresh
  cursor seed at the seat's existing read frontier; it never copies a parent's cursors or
  links lineage, including a supplied lineage hint. A CLI-first binding is marked only
  by its own genuine fork lifecycle; its existing cursors stay its own. A later resume
  or unresolved-seat reopen preserves the canonical bit. Process-exit, end-event,
  retirement and mapping invalidation still disconnect the fork normally; a plain call
  may reconnect a process-exit/migrated fork under the existing exact-session/fingerprint
  conditions without competing with a connected sibling. No other disconnect reason
  reconnects on a plain call. A stale worker verdict rechecks the concurrent bit inside
  the deciding transaction. Memberships and receipt obligations remain per seat; ACK
  attribution and read cursors remain per binding. Schema-2 binaries refuse schema 3;
  no store downgrade or historical binding rewrite is implied.
  Accepted lifecycle limit: the observed `/side` is ephemeral with a null transcript path;
  this does not promise restoration of its native conversation after closing it. The
  observed Ctrl-C close emits no SessionEnd, so its binding remains connected until an
  actual native end event or process exit; closure is never inferred from UI state.
  Closing one never infers an end for its siblings. Native `/root` collaboration is internal
  to that side's agent tree. Fresh local sends also stage a passive delivery row for the
  author seat (ht-i4dd). Each binding reads messages sent by its siblings, including a
  side's parent, but never a message whose `sender_binding_id` is its own binding id.
  This applies to every harness through the neutral reader predicates. The local author
  row is never a receipt, explicit ACK recipient, deadline, quorum member or unavailable
  recipient warning. Membership and receipt ownership remain seat-level; ACK provenance
  remains the actual acknowledging binding's claim. The signed `message.sent` audience
  still excludes the author for compatibility with older peers. The author row is local
  bookkeeping staged with a fresh send, excluded from signed-audience comparison, and
  never synthesized by remote/binding-less historical replay. Upgrading does not backfill
  old sends. New bindings retain the existing fresh-frontier semantics: a thread cursor a new
  binding starts at the seat maximum also passes the seat's own author rows above it, and a
  lineage successor's copied cursor passes its predecessor's own sends, so a restarted session
  is never offered, or woken on, the seat's own messages as backlog; sibling mail its
  predecessor had not read stays unread for a successor (ht-y3iv).
  A voluntary leave/rejoin treats earlier author-seat sibling mail as history at the
  new join head; it never promotes such rows to seat-wide legacy pending mail.
  Peer/service rows retain the established pending-mail preservation on rejoin.
  Wake eligibility uses only each reached binding's unread rows: the sender alone owes
  no self-wake, a sibling's display never consumes another sibling's pending row, and
  shared-process composer safety and priority thresholds remain unchanged. Publication
  enqueues author-seat wake work only when a connected top-level sibling has that row
  in its pending view; a sender-only row must not kick the wake lane.
- *Liveness worker (ht-54r.23)*: the daemon re-checks the process fingerprint of every connected,
  open, non-human binding on a cadence (5 s) and, for the candidate's seat, before each wake decision.
  A binding whose process no longer exists, whose pid now has another start time, or that is
  connected with no fingerprint is disconnected `liveness_process_exit` (decision 9: every
  connected agent binding without a fingerprint is disconnected, migrated or not; the migrated 24 h
  grace is archival only; human bindings stay exempt). A C1 reattachment is a lifecycle check-in
  through the general resolver: it reopens the session's own binding when the unresolve ended it (its
  cursors kept), else enrolls one at the seat's read position, runs the enroll hooks, and records the
  hook's current fingerprint (a retried intent submits the current one, never the journaled one); a
  reattachment request without one is refused `liveness_fingerprint_required` (decision 9). Among connected non-concurrent top-level bindings
  of one instance and harness sharing one fingerprint, the latest lifecycle claim stays connected
  and the others, plain-call-only bindings and `managed_launch` placeholders included, are disconnected
  `superseded`; neither of those two kinds ever wins, and a group with no lifecycle-claimed session is
  left as it is (subagents excluded). Disconnection on liveness evidence
  is structural evidence, never a heuristic: it goes through the one `store::bindings::disconnect`
  transition, and the worker never ends a binding, retires, moves or merges a seat. It never judges a
  human binding (a person has no harness process), and it skips seats that are unresolved or retired
  and every seat of a Herdr server under a recovery hold until the reconciliation marker (C2) names that
  server's current recovery boot and epoch. A process-exit verdict (a fingerprint-less binding included) is
  applied only once the seat's server has answered since: the worker keeps it pending and applies it on a later
  pass only if a capture the server's observation lane began after the process was read dead has published
  coherently, and the lane saw no outage in between (its down-to-up count is unchanged and the server is not
  down at that pass); a server that is down, or not attached, gets no verdict and keeps none pending (the named
  host, which never ends its seats' processes, is not held back). Accepted limit: a Herdr server that goes away
  and does not come back, or a remembered server never attached since the daemon started, keeps its seats'
  dead bindings connected until it publishes again, so their presence stays active and no unavailability
  episode opens meanwhile; the next boot's publication and pass unresolve or judge them. A Herdr restart ends its
  panes' processes before the new boot is published, and that publication moves the recovery boot, so the
  marker no longer names it and the seat is skipped until the new boot's pass; a Herdr restart therefore never
  disconnects through the worker: the reconciler's C2 path owns those seats. Past the marker every seat still resolved is proven in
  the current incarnation, so a seat left unresolved, which keeps the hold armed until it is repaired or
  retired, never silences the liveness of the server's resolved seats (ht-hrbx). A verdict is applied only if the binding is still
  connected with the fingerprint it was judged on. Availability follows liveness per binding (C4).
- *Refusals*: an agent call without a harness session id (empty, a `launch:` placeholder, and from
  a `plugin_context:` session), reads included, is refused with `session_claim_required`. An agent
  call that would enroll, reconnect or reopen a binding without a liveness fingerprint is refused with
  `liveness_fingerprint_required`. Both rules are enforced: every CLI call and hook of an agent sends its
  environment's session and fingerprint. The CLI refuses before any daemon call an agent whose session id is
  unset (`session_claim_required`), whose harness process cannot be fingerprinted
  (`liveness_fingerprint_required`), or that runs under `codex app-server --managed-daemon`
  (`managed_daemon_refused`, client-local). A process with no harness ancestor and no harness marker is a
  person and keeps the pane-context path; a person's shell cannot act through an agent seat. The markers
  include registered harness guard markers (`PI_CODING_AGENT` for Pi) and those of
  harnesses without an adapter (`harness::unsupported`; not `AI_AGENT`, which Claude Code sets too):
  a marker without a usable harness claim is refused (`session_claim_required`,
  client-local, naming the marker), never attributed to the person of its pane. Accepted limit: a person's
  shell that inherits one of these markers (for example a terminal opened from inside such a harness) is
  refused too; it acts from a clean shell or runs the command with the inherited variable unset. `human me
  init --operator` is no way out there: it is refused in an agent session (A4 *Agent to human*).
- *Subagent governance boundary* (ht-54r.20, ht-54r.58; amended ht-aulh): the daemon decides role
  permissions from the canonical binding row it resolves (A2, plus optional `--as <b_id>` fenced
  with `caller_mismatch`). Seat-wide governance entry points (`CheckIn`, `handoff`, `CreateThread`,
  `Invite`, `Join`, `Accept`, `AcceptRequired`, `Reject`, `Leave`, `SetTopic`, `SetThreadName`,
  `Archive`, `Reopen` of non-`ds<10>` threads, `SetWakeOn`/`SetNudgeThreshold`, `SetSeatConfig`/
  `UnsetSeatConfig`, `SelfRetire`, `watch`, `AckModDelivered`, `--relays-user`/`--user-intent`)
  refuse any claim resolving to a `subagent` binding row with `top_level_required` (and CLI
  early-refusal paths fail closed before dispatch). Writable `subagent` bindings may execute only
  the scoped A5 allowlist (`send` into active seat-joined threads or own `ds<10>`, `reopen` of own
  archived `ds<10>`, `ack` / display ACK / hook completion strictly for own `Session(self)`
  receipts, `AdvanceCursors` on their own stream, and `summary`). Where a subagent has no stream of
  its own (no recognizable session/agent claim), its text `inbox` stays a plain read-only read that
  carries no claim, moves no cursor and settles nothing.
  Client-side role derivation fails closed: a malformed subagent marker (a `CODEX_THREAD_ID` that is not
  a valid id) is refused, never read as the top-level session. This is cooperative, on the recognized
  claim: an indirect Claude wrapper script outside the PreToolUse rewriter without `--as <b_id>`
  stays attributed to the parent session (accepted limit) and is not refused.
- *Receipt ownership and settlement* (ht-54r.20; amended ht-aulh): receipt obligations are keyed by
  `(message_id, recipient_seat_id, target_binding_id)`. `TopLevelOfSeat` (`target_binding_id = ''`,
  addressed by seat/pane selectors and surviving `/clear` and restarts) is owned by any connected
  writable non-auxiliary `top_level` binding of the seat (an auxiliary `top_level` binding owns it
  only when no non-auxiliary primary is connected); `Session(B)` (`target_binding_id = b<tag><8>`)
  is owned strictly by binding `B` (`binding_owns_receipt`; foreign-only explicit ACK batches fail
  atomically with `receipt_wrong_session`). The first connected writable owning binding to ACK or
  fully display a message settles that obligation once and records `ack_binding_id` (beside the
  historical `ack_generation`, which is the mapping generation). A later ACK of an already settled
  obligation by an owning binding succeeds with no change and the first `ack_binding_id` stays. An
  ACK by a binding disconnected by process exit or migration reconnects it first (a plain call
  carrying its live fingerprint does) and then settles. A binding disconnected as superseded, ended
  by a harness end event or retired with its seat is not reconnected by a plain call (only a
  lifecycle check-in of that session reclaims it), so its ACK is refused as a stale-context ACK
  (`caller_unverified`), as is a claim without a fingerprint. Each ordinary send records the acting
  binding as `messages.sender_binding_id`; service-authored sends leave it empty.
- *Lineage* (ht-54r.20): a successor copies its predecessor's cursors, then supersedes it, only when the
  predecessor is a top-level binding of the same seat and harness with the same process fingerprint (pid
  and start time) as the successor's claim; otherwise the hint is ignored and the successor seeds fresh.
  Only a successor born with the lineage copies cursors; linking an already enrolled successor records
  `lineage_from` and moves no cursor (it keeps its own read position, so it never passes mail the
  predecessor displayed after the successor enrolled; main review I2).
  Hermes transport (ht-54r.17): the hint is the `parent_session_id` of a non-delegate top-level
  `pre_llm_call` (a compression or `/branch` successor), carried as `CheckIn.lineage_parent`. The daemon
  resolves it to the open top-level Hermes binding of that session on the claim's seat and verifies it as
  above; a delegate child (`platform` `subagent`) is answered locally by the bridge and is never lineage,
  and a successor whose first claim is a plain CLI call enrolls at the seat maximum and is linked by its
  next `pre_llm_call` without moving its cursors (accepted limit: it inherits the seat maximum, not the
  predecessor's position). Without a parent in the payload, `/new` and compression alike are
  a new binding.
- *Shared seat*: memberships, invitations and receipts belong to the seat, so any binding's join or leave
  applies to every binding of the seat. Bindings of one seat are not separate participants.
- *Human to agent* (ht-54r.4): a human-mode seat holds only its human binding. Any agent binding enrolled or
  reconnected on the seat, and any plain agent call there (a touch included), ends the human binding
  (disconnect `replaced`, then `ended_at`). Allowed. A resume after that end enrolls a fresh binding: an ended
  row is never reopened. Human bindings are exempt from the liveness sweep (no process fingerprint; the seat
  stays human-held until an agent replaces it). Receipt waivers and the wake exclusion key on "the seat holds
  an open human binding", not on the seat's latest binding.
- *Agent to agent, same seat*: a lifecycle check-in (startup, `/clear`, resume) adds the session's own binding, or reconnects it; it
  disconnects another binding only through the same-process rule or lineage (A4). Allowed. A check-in by a different
  agent harness on the same seat adds its own binding; no client-local context of another harness is retired.
  A `managed_launch` placeholder is replaced by the first top-level agent binding of the same harness that a
  lifecycle check-in enrolls or reconnects on the seat, and only by that: other bindings, other harnesses'
  placeholders and the person's binding are untouched, a Current (tool-boundary) check-in never adopts or
  registers it, a `launch:` session is never a caller, C1 continuity never matches it, and it never supersedes
  a session of the same process (it is no session). The launch keeps the seat generation, so no generation
  allowance exists (ht-54r.4). A launch whose started process already holds a connected, non-concurrent,
  lifecycle-claimed top-level binding of the same harness on the seat (same pid and start; the binding a
  lifecycle or fork check-in wrote, never `managed_launch` or the plain-only `cooperative_env_session` that a
  tool-boundary enrollment writes: the launched agent checked in first) records no placeholder and reports
  that binding (`recorded: false`), so no placeholder outlives its own session's check-in (ht-t17l).
- *Agent to human*: the daemon refuses a human lifecycle check-in while any agent binding of the seat
  (`cooperative_*` or `managed_launch`) is connected, unless the request is `--operator`; a successful
  `ht human me init` ends the seat's disconnected agent bindings (`ended_at`), and with `--operator` also the
  connected ones (disconnect `replaced` first) (implemented, ht-54r.4). `ht human me init` additionally refuses
  when agent evidence is present: an agent-session variable in the caller's environment (*Agent session* below;
  it includes every person-guard environment marker registered adapters declare, today `CLAUDECODE`,
  `CODEX_SANDBOX`, `CODEX_SANDBOX_NETWORK_DISABLED`, `ANTIGRAVITY_AGENT`, `OPENCODE`, and those the registry lists
  for agent harnesses with no adapter, `PI_CODING_AGENT`), or Herdr reporting a registered adapter's recognized
  native host kind in the pane. Registry metadata alone never establishes native recognition, continuity or caller
  authority. Unregistered agent kinds are not evidence, and a failed Herdr read counts as no evidence. `--operator`
  overrides only Herdr's report (and, daemon-side, a connected agent binding), never an environment variable,
  through a local per-execution mark set only after the daemon accepts the request (implemented, best effort,
  client-side).
  *Agent session* (implemented, best effort, client-side): person attribution is never an agent's. `ht human me
  init`, with or without `--operator`, and every person-pane command that selects a Human context are refused
  when the caller's environment carries an agent-session marker (`Registry::agent_session_markers`: every
  registered environment marker, guard or output form, and every caller shape's session variables, today also
  `CODEX_THREAD_ID`, `CODEX_SESSION_ID`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_PID`, `HERMES_SESSION_ID`,
  `ANTIGRAVITY_CONVERSATION_ID` and opencode's session variables; matched by presence). A recorded `--operator`
  mark does not lift it, nor does a `human retry` that replays a person's retained intent (the frozen Human
  claim is refused the same way). The refusal names no override: it says the command is for a person in their
  own shell pane. Refusals that may reach an agent session for a person-attribution or agent-evidence override
  (this one, the root `me init` actor-route refusal, and `legacy purge`'s agent-evidence refusal) never name
  `--operator`; the override is documented only in help text and docs for people. Hints that name an operator
  repair (`seat rebind`, `resolve --new-seat`, `retire`, `--replace`, in unresolved-seat refusals and health
  diagnostics) are exempt: those repairs attribute no person. The evidence is
  the variable names alone (cooperative, not adversarial verification): the caller derivation's process-ancestry
  walk does not run on the `human` path, so an agent harness's tool child that carries none of the variables is
  not detected, nor is an agent that unsets them (accepted limit). A person whose shell inherited such a variable from an agent runs the command
  with it unset (the *Refusals* accepted limit). Operator repairs (`seat rebind`, `resolve
  --new-seat`, `retire`, `--replace`) and administrative recovery record `operator:local-user:<uid>`, never a
  person, and are unchanged.
- *Second agent*: `launch` refuses to start an agent for a seat whose bound agent (`cooperative_top_level`
  or `managed_launch`) Herdr reports live in another pane (implemented).
- *No composer wake (named seats without a verified tmux hint or whose connected top-level bindings all belong to harnesses with no blocked-screen recognizer; hc seats until upstream wake)*: such a seat's per-target wake answer is `None`, so
  nothing types into its composer and delivery-contract rules 5 and 6 are degraded: p0 ACK requests,
  invitations and warnings arrive on the seat's next turn, and nobody wakes it unless a live, unstalled mod
  channel does. Rules 1-4 hold (a seat with no wake is never nudged). The nudge threshold is inert there: `nudge-threshold N`
  still records the value and prints `herdr-threads: SEAT has no idle wake; threshold has no effect` (M12). Soft pokes
  and recipient-side deadline reminders are not sent (the host has no wake lane, and a named seat none of
  whose bindings is open is never a poke candidate); a deadline yields only the sender's overdue line, which reads `wake=no_wake`, plus ` offline` once
  the seat's bindings ended (M19). The degradation is stated once in SKILL.md (K2) and a host-side tripwire test
  fails when any implemented host kind answers `None` while SKILL.md does not explain `no_wake`.
- *Wake, hc terminal seats (H1g, ht-kqrt.48)*: a herdr-core terminal seat has no composer wake until herdr-core
  offers an upstream way to type into a terminal (`HcHost` is `wake: None`; `safe_wake_target` is `None`). Its
  caller site is `HC_TERMINAL_ID` with `HC_TERMINAL_SOCKET` (the core's socket is the claim host and the host
  locator a request carries, the terminal id its target), guaranteed by `PROTOCOL_VERSION = 10`
  (`skew_guard` enforces exact protocol equality). It enrolls through its hooks and sends, reads, ACKs and accepts like
  any seat; items reach it in-turn (hooks) or through a live mod channel, which the mod's watch child keeps with
  `HC_TERMINAL_ID`/`HC_TERMINAL_SOCKET` forwarded and never stopping on `no_pane`. A sender whose ACK request or
  p0 send names such a seat without a live channel gets `wake=no_wake` once per (sender, seat) episode
  (`no_wake_reports`, N6); a live mod channel reports none. `seat retire --self` from it is refused (M20: it
  has no name).
- *tmux wake hint (named seats, N2-hint)*: a named caller inside a tmux pane sends `tmux:<socket>:<server_pid>:<pane>`
  (from `TMUX` and `TMUX_PANE`) in `ResolveSeat.tmux_hint` or `TurnStateReport.tmux_hint` (every hook that reports a turn
  edge), never in `CallerClaim` and never as `locator_hint`. The
  daemon accepts it for a binding only when `tmux -S <socket> display -p -t <pane> '#{pane_pid} #{pid} #{pane_in_mode} #{pane_input_off} #{synchronize-panes} #{pane_width} #{pane_active} #{window_active} #{session_attached}'` (2 s deadline)
  answers the hint's server pid and the pane's process is the subject's process or an ancestor of it (the subject is the
  claim's harness fingerprint when the report has one, else the calling process, so the binding anchors on the harness
  and not on a short-lived hook); the verified
  binding is held in daemon memory only (lost on restart, pruned when its process exits) and the host's per-target wake
  answer is `Composer` while any live verified binding of the seat exists and the wake gate can type
  (`gate_never_types` false: some connected top-level binding is of a harness with a blocked-screen recognizer), else `None`. A failed check (a reused pane
  id, a stale `TMUX_PANE` inherited into a nested Herdr session, a missing server) records nothing: it only leaves that
  binding without a wake path and never moves, rebinds or ends a seat. The hint is the caller's claim, checked against
  the process table and tmux itself (A2); anything that can run as the seat's process in that pane can obtain wake.
- *tmux composer wake (named seats, N2-wake)*: a named seat with a live verified tmux binding is woken by the
  built-in host's own wake lane (pacer, reachability, Health) like a Herdr pane: `send-keys -t <pane> -l <wake text>`
  then `Enter`, read back with `capture-pane -p` through the bound harness's composer policy (and, when the policy asks for it, one `capture-pane -p -e` as Herdr's styled read, keeping the detection read when that one fails), and `C-u` only when the
  harness opts in and the composer holds exactly the wake. The wake is decided per pane (rule 4): over every live
  connected top-level binding of the seat the pane is idle only when all are idle; one busy binding, or one `Unknown`
  (a daemon restart, a binding that has not reported), gives no typing for that attempt. The same holds when
  the screen is not recognised as unblocked (`screen_blocked == Some(false)` is required), the composer is not read
  empty (a draft is never typed over, never stashed), and when `#{pane_in_mode}`, `#{pane_input_off}` or
  `#{synchronize-panes}` is non-zero (copy-mode or another mode, input disabled, synchronized panes): each is a
  pre-send refusal retried on the ladder, treated as busy and never reported as `no_wake` (for a seat the gate can
  type into; a seat whose harnesses have no recognizer answers `None` and is reported `no_wake`); a focused pane
  (`#{pane_active}` and `#{window_active}` set and `#{session_attached}` non-zero, read for the wake's own pane) also needs
  A4's minute of observed empty composer samples on the daemon's monotonic clock, under the rules A4 *Wake* states, and each
  held attempt is such a pre-send refusal, recorded as the `focused` wake block; the copy-mode scroll
  position is never touched. The hint is re-verified at the wake's pane query (server pid) and at bind (ancestry). A
  daemon that holds a wake-armed binding (verified hint, live fingerprint) does not idle-exit, so a p0 more than
  10 min after the seat's last hook still wakes it; the binding is pruned when its process exits and the daemon then
  exits as before. Accepted limits: no server-side draft guard beyond the composer read-back and the exact-text
  clear; a harness with no running-turn recognizer (`screen_turn_running` is `None`) stays unwoken after a user
  interrupt until its next hook, and one with no `screen_blocked` recognizer is never typed into: its tmux seat answers `None` and its sender reads `wake=no_wake`; the hint, the turn
  state and the keep-alive live in daemon memory, so after a crash, upgrade or explicit stop there is no wake until that
  binding's next turn edge (a tool hook restores nothing, and that turn is not idle anyway); the sibling set is the seat's connected top-level bindings, so a sibling in another pane
  also holds the wake (conservative); tmux drops OSC 7501, so no self-reported status exists (T5).
- *Wake*: a wake prompt goes only to a native host kind declared by the bound registered adapter
  (implemented). Recognized aliases do not change the binding or merge seats. A missing composer
  provider defers ordinary idle/done wake; soft poke and stash/restore also send no keys. A seat whose
  wake targets all belong to a harness that wakes only through its own channel (a `Channel` delivery policy
  and no composer policy, `wakes_only_through_channel`) is no native wake or poke target, dormant or
  connected: with its channel down nothing is reserved, attempted or refused, so no refusal ladder runs; the
  channel wakes it once registered, its turn hook delivers on its next turn, and its sender reads
  `wake=no_wake`. A seat with any target the host can type into keeps the rules below, and its
  channel-only targets are left out of the reservation, so the host is never asked to type into them.
  *Per binding* (ht-54r.13): a seat may hold several bindings, and a wake is decided per connected
  top-level binding. A wake is reserved per seat (the fence is the seat's mapping generation, so a binding
  enrolling or reading its mail does not void it) and names as targets the open, connected, top-level,
  non-human bindings placed on the observed terminal that have something to act on (seat-level attention
  such as an invitation, receipt or warning reaches every one of them; otherwise the binding's own unread
  mail). Subagent, disconnected, ended and human bindings are never targets, and a seat that holds a human
  binding is never woken. One exception, the *dormant* binding (ht-unmk): a harness may run no hook until its first
  turn, so a session resumed in the pane sits idle unknown to the daemon. With no top-level binding of the seat
  connected, the last disconnected top-level agent binding (not a fork, `concurrent_session`) is a target when a
  process exit or a harness end event disconnected it (`liveness_process_exit`, `liveness_end_event`: an end event such as Codex's SessionEnd on `/quit` does not stop the same session being resumed in the pane), or C1 host session continuity opened it disconnected (`host_session_restore`, ht-iygh D1), and it has something to act on at the seat's threshold,
  placed on the observed terminal and seat generation like any target, and only on a host that can wake a target with no live
  process (`HostKind::wakes_dormant_target`, today Herdr): a named seat's verified tmux binding ends with its process and hc
  has no composer wake, so such a seat gets no dormant target and its sender reads `wake=no_wake`. It authorizes nothing but an ordinary wake
  prompt (never a soft-deadline poke, whose text names threads): no binding, seat, cursor, receipt or availability
  changes, and the session reconnects only through its own later check-in. A session that connects voids a wake
  still reserved for the dormant target, and a refused one retries at up to 5 minutes, since nothing else clears a
  pane that stays in a shell. Only the seat's newest 4096 pending rows are read for it, an accepted limit: an admitted
  item buried under that many silent ones no longer wakes the seat, and still arrives on its next turn. Its pid is stale, so the composer wake takes it on any Herdr-reported foreground
  process of its own pane (no foreground report, no wake) and the native recheck requires Herdr's agent kind there
  to be its harness and awaiting input. An accepted limit: another session of that harness in the pane, which the
  seat would enroll anyway, gets the wake; so does a pane whose session ended for good and that holds another session of the harness. A pane left at a shell after an end event is never typed into (no foreground agent, or `empty_shell` occupancy) and its refused wake retries on the dormant ladder. A target whose writable mod channel is live and not stalled is woken through that channel
  and is never also typed to. The composer wake (typing into the pane) goes at most once per seat per wake:
  only to the one target whose fingerprint pid is among Herdr's pane foreground processes (the non-shell
  entries of `pane.process_info`; a harness launcher and its native child, and any helper the harness
  runs in its foreground process group, are all foreground), and with several targets only when Herdr
  reports the pane idle (its agent status idle or done and its composer read empty: a wake of several
  targets classifies the composer as a poke does, ht-esl; a host that classifies no composer, such as the
  named host, never reads idle there, and a named seat's tmux wake gate decides it instead). Membership is exact pid equality: an ancestor or descendant of a foreground
  process is not a match. No match, several matches, no fingerprint or no foreground report means no composer wake, with
  no fallback to the latest claim or touch, even for a seat with one target (nothing is guessed, and the
  refusal is pre-send so the reminder ladder does not climb). One exception (ht-327): several matching targets
  with the same fingerprint pid and harness are bindings of one process (a plain-call-only group the
  same-process rule leaves connected, such as the in-process `/side` sessions of a Codex TUI), and a wake for
  seat-level attention (an invitation, receipt or warning, or a receipt's soft-deadline poke) types once into
  that process's composer: the item reaches whichever of its bindings takes the turn, so no binding is
  chosen. Like a single target it is not held to the several-targets idle condition: a composer read that
  cannot classify it leaves it `Unknown` and it is still typed into. Since it names several targets it takes the
  classified read too (ht-esl), so typed input or a working agent that read shows refuses it at once, and the
  adapter's final composer read immediately before submission still refuses typed input and a busy agent. After that read, and immediately before typing, the wake asks again whether it is still owed: a turn that served the item and ended while the attempt was in flight gets no wake (a pre-send refusal; ht-78f6). For a receipt or invitation it is owed only while one is still pending (an ACK or accept since the reservation owes no wake; ht-j3by) and every binding of the process is
  unserved (one served in its turn served the process), and a binding whose mod channel woke it takes its process's other bindings off the composer
  targets. Seat-level attention includes a delivery row the seat's nudge threshold admitted (reason `lazy`,
  the lazy frontier admitted by `NudgeThreshold`): under message priority delivery (D9) a bare `--nudge`
  (p0, no `--require-ack`) makes no receipt, so this row is what wakes the seat, and it takes the one-process
  composer wake as `pending_receipt` does (orchestrator decision at the ht-327 merge; the item is shown
  to whichever binding of the process takes the turn, as before). Unlike a receipt, a delivery row is each
  binding's own stream, so its owedness is decided per binding (below). A wake whose reasons name no such item still
  needs a unique match, and a threshold-silent row (priority above T) never reserves a wake at all.
  Second exception (ht-f0xn, user decision 2026-10-26): a target whose harness declares
  `BindingPolicy::process_spans_seats` (one server process hosts the sessions of several panes, each pane
  running its own client: the Hermes 0.22.1+ gateway) is never a pane's foreground process, so its match is
  pane-scoped: when no target matches by exact pid, it matches when Herdr reports any non-shell foreground
  process in the pane (an exact-pid match always takes precedence, so a stale gateway binding never hides
  the pane's live foreground binding of another harness). When Herdr reports no non-shell foreground process
  because the pane's root process (`shell_pid`) is alone in its foreground, that root process is classified by
  the adapters' declared process shapes (`CallerEnvShape` process names and match, through the registry): when it
  is a harness that spans seats and the targets of that harness are one composer (exactly one target, or several
  that are bindings of one process: the same fingerprint pid), they match (a client `exec`ed as the pane's
  program, ht-fr7c.7); a root that is a shell, an unrecognized program or a harness that does not span seats,
  or targets of the harness in different processes, is no match. The pane is
  still the binding's own (targets are the bindings placed on the observed terminal, by their cooperative
  A1 pane claim); the native recheck still requires Herdr's agent kind there to be the bound harness, and
  the adapter's composer read still requires an empty, idle composer. Several matches follow the rules
  above (one pid and harness is one process; otherwise no match). Accepted limit: the pane's client is not
  tied to the binding by pid, so the wake reaches whichever session of that harness the pane's client runs;
  that session holds the same seat (its pane claim places it) and its turn hook delivers the seat's items.
  Only a reservation that names no targets
  (a legacy source) keeps the single-harness rule. A soft poke follows the same targets and rule.
  *Served in-turn* (ht-705, A8): a target that was shown every pending receipt (or invitation) the wake is
  reserved for inside its own turn is owed no wake for it; the seat-level candidate drops those items only
  when every target was served, so one binding's turn never hides a sibling's owed wake. Immediately before
  the prompt, after the reservation fence, the daemon rechecks the binding the composer chose (or, with no
  composer choice, the seat-level binding a registered or recovery-hint wake reaches) against its own records; a served
  binding gets a pre-send refusal (nothing typed, the ladder does not climb) and an unserved sibling's wake
  stays owed for a later attempt. A target that already displayed the threshold-admitted frontier delivery row the
  wake is reserved for (reason `lazy`: its cursor passed the row or its displayed mark holds it, decided from that binding's own records, never the
  seat-wide delivery-row state) is owed no wake for
  it, but a one-process composer wake for that row stays owed while any binding of the process still finds it
  unread, and is refused (pre-send, nothing typed) only once every reached binding displayed it (main review I4,
  ht-yha.62; this reverses the ht-yha.45 wording, under which a `/side` sibling's display refused the idle main
  binding's wake on every retry). The row is owed only while the seat's current nudge threshold still admits it
  (`THRESHOLD_ADMITS_SQL`): a threshold lowered past it since the reservation owes no wake (pre-send refusal;
  ht-98ih); a raised threshold only admits more. The accepted cost is at most one composer wake after a sibling's display: a
  submitted wake keeps the frontier reserved, so it is not retried until a newer row is admitted. A wake
  reserved for several reasons is owed while any of them is (receipts and invitations by the every-binding
  rule, the row by the any-binding rule).
  Verified 2026-10-11 (`evidence/ht-54r.89/summary.md`, derived fingerprints, no harness logged in): the
  fingerprint pid is a foreground process for Claude 2.1.296 (live: `CLAUDE_PID` among seven foreground
  processes), Codex 0.162.1 native and via npm (node launcher plus native child), Hermes v0.21.5 and
  agy 1.3.3. Unverified: any real binding row, Hermes through `herdr-threads launch`, and a harness
  running tools. A fingerprint outside the foreground group (an ancestor or descendant) is not
  matched and was not observed.
- *Poke*: a soft-deadline poke is the fixed reminder
  `herdr-threads: receipt due in <N>s on <thread-ids>; run herdr-threads inbox` (thread ids only),
  submitted through the wake dispatcher and its limits to the seat's bound native agent of the bound
  harness. It is decided from a fresh observation immediately before the prompt, only when the pane is not
  focused, the composer is empty, and the agent is idle/done. Working agents are
  always deferred; there is no turn-time poke capability (ht-poh.42). Existing exact-version recipe declarations remain
  historical captured qualification, not operational admission. Ordinary daemon observation resolves
  executables without probing runtime metadata; absent current-runtime qualification declares neither
  capability. Valid contract input, historical version evidence and manifest/release ladders cannot
  qualify the current runtime or grant compact recovery, composer stash or native
  receipts. Until a separately safe current-runtime qualifier exists, richer behavior remains unavailable.
  It is never sent in an approval or
  question state or an unknown state. A poke carries no authority and changes no receipt state other than
  `soft_poked_at`, which is set only when the host accepts the prompt; the hard-deadline warning stays the
  backstop. When an ordinary wake is due for the same seat, one prompt goes out with the poke text, and only
  when the poke itself is eligible and needs no stash.
- *Mod channel*: while a mod channel is live for a seat (from registration until its stream ends, through a
  30 s reconnect grace after a drop, and through a 30 s seat-level rebind grace after `Close{binding_changed}`),
  and only when that adapter's delivery policy says the harness is woken by the channel (`idle_wake: Channel`),
  no native wake prompt or poke goes to a binding it serves (the question is per binding: a seat's other
  bindings without a channel are still woken natively) and that harness's check-in results omit the attention digest
  and ready commands; pending attention stays pending and deadlines and hard-deadline warnings keep running,
  reaching the agent through the mod. A grace that expires, or a `Close` for `retired`, `unresolved`,
  `stalled`, `disabled` or `stopping`, removes the channel and kicks the wake lane. *Stall handover*: a
  channel is stalled when its last mod ACK (or its registration) is more than 10 minutes old and an ordinary,
  non-truncated pending receipt for the seat, published at or before the last pushed attention frame, is
  itself more than 10 minutes old; the daemon closes it (`stalled`) and refuses re-registration of that
  binding generation for 10 minutes, so the native ladder with its composer guards is the only delivery path
  during the cooldown (contract; implemented by ht-j16.2 and ht-j16.4).
  - *Idle is read, not assumed.* Herdr's `agent_status` does not show typed input, so the adapter also reads
    the composer (`agent read --source detection`). The state is idle only when `agent_status` is `idle` or
    `done` and the composer is empty; composer text is typed input (human input); a `working` status with an
    empty composer is an active turn, and with composer text it is unknown (a poke would merge into the
    draft); `blocked` is an approval or question. Claude's placeholder counts as empty only when it is exactly
    a captured placeholder (`docs/evidence/poke-spike/findings.md`); any other placeholder-shaped row is
    unknown and skipped. Claude Code draws a prompt suggestion in the composer after a turn, and the
    detection text cannot tell it from typed input, so a Claude detection read that is not known empty
    (composer text, or an uncaptured placeholder) is refined by one styled read (`agent read --source recent
    --format ansi`; styling captured in `docs/evidence/ansi-composer/`): with an undimmed prompt glyph,
    composer text drawn only dim (SGR 2 and no other attribute or colour) is a placeholder or suggestion and
    reads empty, wholly unstyled text is typed input, and any other mix is unsafe typed input. A failed,
    plain-text, other-source or unparsable styled read, a dim glyph or no composer on the styled screen keeps
    the detection read. Accepted limit: a Claude release that drew typed text dim behind an undimmed glyph
    would read as empty, and a wake would be typed after that draft. Claude's busy-turn guard scans up to 8
    non-empty footer lines below the composer rule (or tail when unreadable) and up to 16 tail rows for
    approval dialogs. Codex's empty placeholder is
    exactly its main one (`Ask Codex to do anything`); non-empty or uncaptured text other than the fixed
    `/side` placeholder (`Ask a follow-up question`) or sub-agent disabled placeholder
    (`Viewing sub-agent — direct input is disabled`) and image/pasted placeholders is refined by the styled
    read (`read_styled`): dim (SGR 2, ignoring composer background) behind an undimmed `›` glyph and with
    background-filled trailing spaces stripped reads as empty (main placeholder or autosuggest), non-dim
    default-fg text (ignoring composer background) reads as `Text` (draft), and any mixed style reads as
    `Unsafe`. Active `• Working (... esc to interrupt)` lines in the 24 non-empty lines above the composer
    make composer reads `Unreadable` (except beside the `/side` placeholder, so queue wakes beside busy
    `/side` keep admitting); `/side` split-pane cutting locates `│` by Unicode display width in both
    composer reads and running-turn checks. Codex's `/side` placeholder reads as text on both plain and
    styled reads (native typing defers) and is
    classified as an idle placeholder only by queue admission (`ComposerPolicy::is_idle_placeholder`; see the `/side` queue-wake section); its sub-agent view's placeholder, under which Codex blocks a typed
    submit, is typed input. `agy`'s composer reads use the same styled refinement whenever detection text is
    non-empty or unreadable: dim (`SGR 2`) or muted-gray (`90`, `38;5;7`, `38;5;8`, or grayscale/low-saturation
    indexed/RGB) composer characters without default-fg draft characters read as empty (placeholders and
    autosuggest), default-fg text with an optional whitespace-separated right-aligned muted hint on the
    first row reads as `Text`, and inline mixed styles read as `Unsafe`; wrapped 80-column approval dialogs
    and the full-screen `alt+j` subagent approval picker (`↑/↓ navigate` + `> N.`) remain blocked over the
    tail 16 rows. A recognized status box below the composer holding background subagent (`Agent(...)`) and/or
    timer/command rows is peeled so an idle parent composer can be woken while background children run
    (including beside an inline `┃ ... ctrl+k approve · alt+j manage` subagent approval card, user decision
    A2, ht-ka7p; a parent spinner above the box, `esc to cancel`, a draft, an overlay, or an unrecognized row
    in the status box still refuses). Accepted limits: an `agy` release drawing typed user text in muted gray
    or dim would read as empty, and one where an inline subagent approval card intercepts Enter from the
    parent `>` composer would require gating on that card. The Hermes reader (`docs/evidence/hermes-composer/`): Hermes 0.22 runs its
    agent loop and hooks in an auto-spawned gateway (a child of the first pane's TUI), so a Hermes
    binding's process is never the pane's foreground process; Hermes declares `process_spans_seats`, so
    the composer choice matches the binding's own pane instead (the second exception above, ht-f0xn).
    Herdr reports a Hermes pane `idle` throughout a turn, so the reader is
    the busy guard: it reads a composer only on the idle screen shape
    (a top rule with no live status, up to three wrapped footer lines below the bottom rule, no overlay panel right above the top rule); a
    busy turn (with any in-turn approval, clarify, sudo or secret prompt), the model picker, the command
    palette and the first-run consent screen are unreadable. Hermes draws a random example prompt in its empty composer, so composer text there is refined
    by the same styled read: italic text across wrapped composer rows is the placeholder and reads empty, wholly unstyled
    text is typed input, any other mix is unsafe. Accepted limits: a Hermes release that drew typed text
    italic, or showed a busy turn or an overlay in that exact idle shape, would read as empty; Hermes'
    classic layout and a hidden status bar are unreadable, so such a Hermes is never woken. An unreadable composer, a failed read or any other status is
    unknown and skipped. The same reader classifies observations and final native delivery admission.
    Ordinary native wakes also require an empty composer, checked after their final
    identity/status recheck. A missing registered composer provider, nonempty composer or unreadable composer refuses delivery before input is sent;
    pending attention and receipt obligations remain intact and the prior retry ladder is restored.
    This is an observed-empty admission, not an atomic composer reservation. In the shared Native
    composer path, the composer read, canonical `still_owed` check and separate host prompt submission are
    distinct operations; the prompt has no compare-and-set against the observed composer. Concurrent
    typing after the read can therefore receive an appended wake marker and be submitted with it.
    This host-level limit applies to Native composer submission, including fallback, not the
    programmatic queue transport. It is not Pi-specific. The final canonical check
    protects whether the wake is still owed; it does not revalidate the editor buffer atomically.
    Separate P2 follow-ups outside the Pi epic are `ht-gkvv`, an upstream conditional prompt that
    submits only if the composer still matches the read, and `ht-1g1c`, a neutral last-moment reread
    that narrows but cannot eliminate the check-to-send gap.
    Unfocused empty panes may wake immediately. Focused panes require a minute of observed empty
    composer samples, measured with the daemon's monotonic clock. Qualification is process-local,
    bound to seat/target/terminal/harness/server identity, bounded to 1024 windows, and restarts after
    a failed final admission, a successful send, clock reversal, or a sample gap over one minute.
    Intervening composer reads that fail or observe nonempty/unreadable input reset qualification.
    Soft-deadline-only pokes retain their stricter unconditional focused-pane skip; the one-minute
    focused rule applies to ordinary wakes. Programmatic (queue) admission has no focus dwell and neither reads nor
    resets these windows. Status/focus checks and screen reads are an approximation,
    not keystroke telemetry.
  - *Drafts are deferred.* Attention never stashes, clears, retypes or submits a known draft, including
    soft-deadline pokes even if an old recipe declares composer stash. Existing adapter stash helpers
    are retained but the notification dispatcher never invokes them. A parked draft or unreadable
    screen can defer typed (native) attention indefinitely. A programmatic (queue) wake is not deferred
    by a draft the harness recognizes in its own composer: it never types into, clears or submits the
    composer, so the draft is left as it was (ht-162h; see the `/side` queue-wake section). Claude suggestions may also defer delivery where no styled
    read is served, unless disabled through the existing user-approved setup option; this change never
    edits configuration.
  - *Verification is read-only.* A held marker yields an unsubmitted diagnostic/uncertain delivery;
    verification never sends an additional Enter, which could submit newly typed user text.
  - *During a turn.* Unsolicited attention never queues into a reported active turn. The dispatcher
    refuses ActiveTurn and both native prompt entry points require idle/done. Pending obligations wait for a later eligible observation.
    Composer emptiness never establishes idle status. These host status observations are sampled
    screen/lifecycle inference, not independent proof of physical turn completion.
  - *Post-send verification.* The read-only check never changes the composer or sends keys.
  - *Declarations.* Claude 2.1.287 declares both (spike evidence). No Codex recipe declares either: the
    spike tested Codex 0.160.0 (mock provider), which no recipe covers, so Codex seats are poked only when
    idle with an empty composer. Claude's `composer_stash` declaration currently never stashes, because no
    Claude composer text is known to be a typed draft.
  - *Retry spacing.* A seat whose poke was skipped or failed is re-evaluated no sooner than the wake retry
    spacing afterwards, so an ineligible seat costs one observation per spacing rather than one per tick.
    The spacing is in memory; a restart re-evaluates once.
- *Hook-pull delivery*: a harness whose adapter declares `HookPull` has no channel and no wake change: the
  existing native wake applies, and its turn's `PreInvocation` pull delivers. Tool-boundary check-ins of such a
  seat omit the attention digest and ready commands; its lifecycle check-in keeps them. Pending attention stays
  pending, and deadlines and hard-deadline warnings keep running.
- *Wake receipt* (ht-wake-loop): a submitted wake expects the session to reach the daemon. Evidence is
  `seat_contact`: the daemon's own process-local record of the latest call claiming the seat (any claim-bearing
  mutation, delivery pull or confirm, cursor advance, and the inbox and attention-digest reads a hook or the model
  issues), compared with the wake's reservation instant, which precedes the typing; reading the item ends the wake
  work by itself. A wake typed but seen still held in the composer (an unsubmitted verification) is judged the
  same way. When the ladder's next retry is due and neither happened, the daemon records that attempt's
  outcome `unreceived` (an overdue warning then names `wake=unreceived`) and retypes nothing for that
  attention while the seat stays silent and its wake targets are unchanged; a newer item (an advanced
  attention frontier: a new invitation, receipt, warning or admitted row) gets its own wake (delivery contract
  rule 5), and any later contact, a changed target set, an end of the wake work, a Herdr reconnection (the wake
  lane's outage recovery) or a daemon restart resumes the ordinary ladder. The record is a hint (A2): it is keyed by the claim's
  cooperative seat and native session, never proves which session ran, grants
  nothing and changes no receipt, binding or authority; it only withholds a retyped wake. A native wake targeting
  connected non-placeholder bindings (`WakeTarget.native_session` set on every target) is received by a call from any
  of those target sessions (so a disconnected/superseded binding's calls never falsely settle a wake targeting a
  different connected binding, while multi-target same-process wakes such as root + `/side` settle on any connected
  target's contact; dormant and `managed_launch` targets keep seat-scoped contact); a queued wake (root session
  targeted while `/side` sessions are present) is received only by a call from a binding carrying the root's native
  session UUID, so side contact neither settles it nor lifts `unreceived`; a queue-selected attempt that fell back to
  native uses the native target rule above. In addition, the scheduler caps submitted wakes at four
  (`MAX_SAME_FRONTIER_WAKES`, covering the four-step `[30s, 60s, 120s, 300s]` ladder) per unchanged
  `(frontier, targets, programmatic_wake)` in memory (ht-elww): pre-send refusals and `OutcomeUnknown` do not count,
  and the cap lifts immediately on any newer attention frontier (`frontier.advanced_beyond`), target change,
  `programmatic_wake` flip, due programmatic fallback, or clearing of actionable work; overdue warnings, pending
  receipts, in-turn/inbox delivery and soft-deadline pokes are unaffected.
- *Unsubmitted wake clear*: after a wake is seen still held in the composer, a harness whose composer policy opts
  in (`clears_unsubmitted_wake`, today agy) gets at most two presses of its declared clear key, each only after
  a fresh composer read holds exactly the typed wake text and nothing else (an Enter taken as a newline leaves an
  empty row below it). Any other content, including a draft typed after the wake, is left untouched. The
  outcome stays unsubmitted.

**A5. Who may do what.**

Delivery and authority gates read the binding's role, liveness and harness, never its observation provenance. Wake **text** may use the reached
bindings' canonical provenance as cooperative hook-registration evidence: Codex, Claude (the
hooks-only stack, whose `UserPromptSubmit` hook injects at turn start) and Hermes (`pre_llm_call`)
use the content-free prompt only when every possible composer recipient is `cooperative_top_level`.
A final canonical target/evidence comparison restores the inbox hint if bindings changed
after reservation (without invalidating the wake). Plain CLI and managed-launch bindings
retain the inbox hint, as do missing evidence,
recovery hints and parked items. This selects text only; it grants no delivery or receipt
authority and changes no wake eligibility. Hook registration is an observed cooperative
claim, not a guarantee that a later hook executes; the skill's bare-wake recovery remains
available if hooks subsequently stop running.
The CLI's pending-count line uses the same evidence the same way: the daemon reports, in the
reading binding's attention digest, that a top-level binding has no turn delivery (the adapter's
`binding_turn_delivery` for its harness and canonical provenance, and no live mod channel), and
the CLI then prints one `[herdr-threads] N pending: herdr-threads inbox` line on top of that
caller's other text commands. Text only: it reads a digest, displays no item, and settles,
ACKs or advances nothing. A wrong reading costs one redundant line or a missing one; delivery
and wake are unchanged.

| Action | Who |
|---|---|
| seat-wide governance (`join`, `leave`, `accept`, `reject`, `accept-required`, `invite`, `thread create/rename/topic/archive`, `reopen` of seat threads, top-level `check-in`, `watch`, `nudge-threshold`, `config seat`, `seat retire --self`, `handoff`, `--relays-user`/`--user-intent`) | a connected top-level binding of the seat (top-level agent or declared human); never a subagent binding (`top_level_required`) |
| `send` (active seat-joined thread or own `ds<10>` 1:1 session pair) and `reopen` of own archived `ds<10>` | any connected writable binding of the seat (top-level or subagent; subagent 1:1 sends always use `ds<10>` and never create `memberships` rows) |
| explicit `ack` (`Command::Ack`) | any connected writable agent binding that owns the receipt per `binding_owns_receipt`: `TopLevelOfSeat` (`target_binding_id = ''`) belongs to eligible primary `top_level` bindings (an auxiliary `top_level` binding owns it only when no non-auxiliary primary is connected); `Session(B)` belongs strictly to `B`. Foreign-only batches fail atomically with `receipt_wrong_session` |
| advance one's own binding's read cursors (`AdvanceCursors`, a display of its own stream) | any binding of the seat, subagent bindings included; it moves only the caller's own binding cursors and never shifts top-level cursor seeds |
| display ACK after text inbox output | any connected writable agent binding of the seat, strictly for its own owned pending receipts (`binding_owns_receipt`) fully displayed on the page; the daemon decides eligibility again before settlement |
| native hook context receipt completion | an exact connected standard-hook agent binding (top-level for seat/own receipts; subagent strictly for own `Session(self)` receipts on hook-context harnesses, never Pi stdout or hook-pull), after complete context output was written and flushed; no membership acceptance |
| open a mod delivery channel (`watch`) | the pane's top-level session of a push-channel harness through its mod, for its own connected top-level binding (the claim's native session); several bindings of one seat each hold their own; recorded as `cooperative_mod_channel`; it grants no other row |
| mod delivery ACK (`watch ack`) | the connected top-level binding of a push-channel harness that holds a live channel (grace included), the one the claim's key names; the daemon decides each id again before settlement and refuses unknown, unaddressed and truncated ids |
| hook-pull delivery (`DeliveryPullV2`, `DeliveryConfirm`) | the connected binding (top-level, or subagent strictly for own `Session(self)` receipts and own `ds<10>` threads) of a hook-pull harness that the claim's key (seat, harness, native session, agent_id) names, verifying its own `transcriptPath`; settlement only for ids the daemon offered to that binding; the daemon decides each id against A2 again; recorded as `cooperative_hook_delivery` |
| set the nudge threshold (`SetNudgeThreshold`; legacy `wake-on [nudge\|all]` = threshold 0 \| -1) | a connected top-level binding of the seat (cooperative; changes wake eligibility only, never receipts or authority) |
| read seat config (`GetSeatConfig`) | any caller, subagents included (the read carries no claim), for any local seat; a remote seat is refused (node-local) |
| set or unset an agent-tier seat config key (`SetSeatConfig`/`UnsetSeatConfig`, tier `agent`; today `nudge_threshold`) | a connected top-level, non-read-only binding of the seat, for its own seat only (`cooperative_top_level`), decided exactly as `SetNudgeThreshold` (same permit, cooperative payload hash and wake re-judgement); never a subagent, a read-only binding (`HERDR_THREADS_SEAT_READONLY`) or another seat; an agent-tier write of a human-tier key is refused naming `ht human config seat set` |
| set or unset any seat config key on any local seat (tier `human`; today also `programmatic_wake`) | operator decision `operator:local-user:<uid>` of the elected owner's peer (`ht human config seat set\|unset`), recorded under that provenance with no binding; the operator may thereby set another seat's `nudge_threshold` (the A5 exception to "own seat only") |
| check in | the pane's top-level agent (hook) or a human via `ht human me init` |
| record a launch binding (`managed_launch`) | `launch`, after a host-correlated startup with one observable started process; it grants no row above |
| launch an agent on behalf of a linked peer node (`peer_request:<node_uuid>`) | this node's daemon, for a request on an authenticated direct link that negotiated `peer.launch.v1`, decided here (N15); it grants no other row, on this node or the requester's |
| rebind, fresh seat, retire, replace, orphan-thread invite | operator |
| service-authored send, notify, and managed-thread controls (ensure, invite, topic, release, archive, reopen) | the registered service connection |
| summary, summary job, summary submit | the seat's binding or its children (summary workers), all under the seat's claim: read-mostly; submit only stores a validated block for a live lease issued to the seat |
| automatic quiet-channel archive | daemon lifecycle policy, after fresh complete eligibility and protected-work validation; never service-owned channels |
| anything else on behalf of another seat | nobody by design; possible by spoofing (Accepted limits) |

**Seat config (ht-z41e, `seat.config_v1`).** A closed registry (`src/protocol/seat_config.rs`) names every key with
its value type, default, write tier and backing; an unknown key or a value outside the key's type is refused naming
the valid set, and no synonym is accepted (`true` is not `on`). Today: `nudge_threshold` (tier `agent`, -1..9,
default 0, backed by the `seats.nudge_threshold` column and its `wake_on` mirror) and `programmatic_wake` (tier
`human`, `on|off`, default `off`; it enables idle wake through a harness's programmatic transport (today the
Codex queue, Linux and macOS), including the root session while a side chat is open, and is accepted but inert on
a seat whose harness has none). Values live in
`seat_config` (NodeDelta 20): a table-backed key has a row only while set explicitly; a column-backed key keeps only an
audit row (value NULL, the last writer's provenance, binding and time), and every write to it, aliases included,
upserts that row and re-judges the seat's wake (`wake::note_new_attention`) in the same transaction when the value
changes. Seat config is node-local and never replicated; a remote seat is refused with one line. Reversible
retirement and revival keep a seat's rows (a human-tier key survives them); final retirement deletes them in the
transaction that writes the `retirements` row. The agent tier is a cooperative claim of the seat's own top-level
binding (writer provenance `cooperative_top_level`, binding recorded); the human tier is an operator decision
(writer provenance `operator:local-user:<uid>`), which an agent in its own pane can issue only because the person
approves the `ht human` command through the harness permission policy (A1). The CLI's `nudge-threshold` and
`wake-on` aliases keep their clamp of negative values to -1; the generic commands are strict (-1..9).

Automatic archival changes only the channel archive flag and appends a seatless lifecycle event. It
never retires or moves a seat, leaves a membership, settles a receipt or invitation, or releases a
requirement. Explicit reopen starts fresh grace. A thread archives after one quiet hour. Only an
active member blocks: a seat with a connected binding (still needing the idle sample, so
unregistered, held and uncertain occupants block) or a human seat while its pane exists. A member
whose seat has no connected binding, an unresolved or retired seat, and the pending invitations to
and obligations owed by such a seat do not block. A binding migrated from a pre-session-keyed
database counts as active for 24 hours after the upgrade, so an upgrade causes no archival wave. The
archival scan restarts only on membership, member-liveness (binding connect, disconnect, end) and
seat-lifecycle changes, not on fingerprint refreshes, cursor advances or other seat writes. Pending compound handoffs remain protected indefinitely;
completed compound identities are absorbing tombstones. Exact historical completed retry may present
and clean up its retained local intent, even after archival or binding change, but cannot resume any
create/invite/send/launch side effect or revive protection. A legacy hint is reconciled only by exact
immutable compound identity; absence or removal of a local file never completes a canonical fence.

The operator never ACKs, accepts, rejects invitations, sends or advances a checkpoint.
The service never ACKs, accepts or rejects invitations and is never a receipt recipient.

A service-required attachment may reuse a pending ordinary invitation only if no
requirement episode has ever referenced it. Once referenced, the invitation remains
linked to that one immutable requirement, including after release. Reattachment creates
a fresh requirement-owned invitation with its own timing; it preserves any independent
ordinary invitation, its timing and attribution, and the released requirement history.
Releasing the fresh pending requirement cancels only its requirement-owned invitation.
Every new requirement still needs exact-revision acceptance by the addressed seat;
reattachment never accepts membership or settles receipts. Exact operation replay returns
its historical result without reactivating a released requirement. Native ordinary
acceptance selects the newest pending, noncancelled, nonrejected invitation before any
accepted historical invitation, consistently at permit preparation and acceptance.
This lets the seat explicitly settle a preserved ordinary invitation after accepting
a newer requirement without creating a second join interval.

An ordinary invitation rejection is the addressed seat's explicit, accountable decision about one
invitation episode, with a nonblank reason of at most 4096 UTF-8 bytes. It retains the actor seat, binding
generation, timestamp and existing `cooperative_top_level` or `operator_human` observation in an immutable
ledger. New rejections publish an attributed native warning event in the thread; historical info
events remain unchanged on replay (A7). Rejection settles only that invitation's attention and warning
condition: never a message ACK or waiver, an acceptance, or a fabricated join/leave interval.
Declared subagents cannot reject. Required invitations remain service-owner controlled; a recipient must
ask that owner to release the requirement and reread its current state before attempting rejection.
Reinvitation creates a fresh episode; replay of an old rejection cannot reject that new invitation.

Every newly recorded invitation (agent, human or operator; ht-yha.6, D6) is confirming: it stores
confirmation `require_ack` with the explicit or instance-default deadline, is a wake source and has an
inviter-overdue warning (an operator invitation has no inviter seat, so it stores the absent policy, which
is the effective RequireAck; unchanged). A request's `confirmation` (Lazy, RequireAck or absent, from any client version) is
accepted and ignored for the recorded policy; the earlier refusal of an explicit human RequireAck is gone.
The Lazy and absent-policy rules in the rest of this section describe stored pre-upgrade rows only, which are
never rewritten.

Ordinary agent invitation confirmation is an immutable episode policy. Stored pre-upgrade Lazy invitations remain
pending and discoverable at ordinary inbox/hook opportunities, with no acceptance timer or native/mod
wake. Their inherited physical duration/deadline columns retain legacy storage timing only; no canonical
deadline, event, diagnostic or wake projection interprets that timing as a confirmation obligation.
Explicit RequireAck, and historical invitations whose policy is absent, retain a frozen deadline from
canonical creation. Registration and launch never accept an invitation or reset its deadline. Only the
addressed seat's explicit accountable acceptance settles participation; rejection, requirement release
and retirement retain their existing distinct terminal outcomes. Duplicate pending invitations preserve
the first policy, timing and inviter; an already joined target creates no new invitation. Required service
memberships retain their timed participation contract: imposing a requirement on a pending Lazy
voluntary invitation creates a fresh timed episode and preserves the old invitation, origin and keyed
outcome. Releasing that requirement leaves the original Lazy invitation discoverable without a timer.
Explicit human/operator invitation semantics remain separate and unchanged.

**Automatic pair reservation.** `EnsureDirectThread` resolves one immutable canonical channel for
exactly the caller and recipient seats, under the caller's ordinary `cooperative_top_level` or
`operator_human` claim and the A2 deciding transaction. Initial creation joins both reserved seats in that
one transaction and records no invitation (the user's explicit decision D7, always-on in `PROTOCOL_VERSION = 10`):
a pair is a reserved two-seat channel, so the consent an invitation would collect is
given by pair creation itself. The peer's membership interval starts at its own join event, and a creation
policy is validated for shape and otherwise ignored. A pair seat with no cursor for the pair starts at the
thread head as of that join (the auto-joined pair floor), not at its first session's head, so its first
session is offered the opener and every later send; any seat that already holds a cursor keeps it. Joining
is never ACK or check-in. A pair created before the upgrade with a pending invitation keeps it: it reports
`ExistingPending` and still needs `accept`. Across nodes, each pair seat's join is authored by that seat's own home
node (N4, the 1:1 pair auto-join rule).
All ordinary, operator and service enrollment paths preserve the two-seat participant universe;
services cannot adopt or own these channels. Invited seats remain reserved even before acceptance.
Explicit leave, rejection and archival require ordinary join/accept/reinvite/reopen repair, never
automatic resurrection or replacement. Exact operation replay returns historical selection before
fresh A2/lifecycle checks; it grants no permission for a new send. Direct markers freeze the exact
other pair seat independently of ACK requests and are validated at preparation and publication,
including corrupt participant/audience refusal. Lazy messages retain A8. An absent Ensure creation policy preserves the historical
initial timed invitation and exact `ThreadCreated` result bytes. Explicit creation policy
uses a bounded `DirectThreadEnsured` result: canonical thread/recipient, the selection
outcome (created, existing pending or already joined), and the actual pending
invitation's ID, episode, confirmation, effective deadline and inviter. This is the
canonical selection at the original keyed decision; replay never refreshes the
policy or deadline, and local copies remain hints. Historical NULL confirmation is
presented as effective RequireAck while preserving its original deadline and NULL
inviter. Existing episodes and historical absent-policy creation remain unchanged.
Historical `EnsureDirectThread` creation policy (`direct_threads.ensure_creation_policy_v1`,
guaranteed by `PROTOCOL_VERSION = 10`) admits an explicit frozen initial Lazy or RequireAck policy and optional
positive duration. Only creation of a new pair applies it; existing pending or joined
participation keeps its original policy, inviter and deadline, and left/rejected
participation still requires explicit repair. Modern direct sends and automatic
handoffs send the policy with the pair ensure (an auto-joining daemon ignores it). A requested body ACK has its own send-time deadline and
cannot accept an invitation or settle participation. Pair identity remains with its channel history;
there is no seat merge, remapping or generation rollover and no new provenance value.

**Direct session-pair channels (`ds<10>`).** `EnsureSessionDirectThread` resolves one deterministic
1:1 session channel (`threads.scope = 'session_pair'`, `direct_session_threads`, `DirectSessionThreadEnsured`)
for canonically ordered `SessionEndpoint`s `(seat_a, binding_a) < (seat_b, binding_b)` with at least one
concrete `b<tag><8>` session binding, decided against A2 for any connected writable caller binding.
Non-auxiliary top-level callers resolve to the `TopLevelOfSeat` endpoint `(seat, None)` so `child -> --parent`
and `parent -> --seat <b_child>` converge on the same `ds<10>`, whereas subagents and auxiliary top-level
sessions beside a connected writable primary resolve to concrete `(seat, Some(b_id))`. Creation writes zero
`memberships` rows and no invitation, seeding `binding_cursors` at sequence 1 only for the open local
endpoints so `ds<10>` traffic never pollutes seat-wide memberships or wakes the parent/sibling sessions.
Same-seat `ds<10>` pairs remain node-local (`journaled = 0`); cross-seat `ds<10>` pairs replicate via
`thread.direct_session` v1 (`journaled = 1`, converging concurrent creates by min-register
`(created_hlc, created_node)`, N4). Targeting same-seat `TopLevelOfSeat` (`--parent` or `--seat <own_seat>`)
on a seat with no open or historical non-human, non-`managed_launch` top-level agent session fails with
`no_top_level_parent`; targeting an ended session or disconnected subagent fails with `session_disconnected`
naming the parent seat. Sends on an archived `ds<10>` fail with `archived` until either live endpoint
explicitly reopens it, and any ACK target on a `ds<10>` send must name only the other endpoint.

**Voluntary self-join.** An explicit `join THREAD` enrolls the caller's seat in an active
thread of its instance under the ordinary A2 deciding transaction and its existing
`cooperative_top_level` or `operator_human` claim. The immutable native-authored join
info event retains actor seat, binding generation, observation provenance and decision
time; the membership interval starts at that event's canonical decision sequence.
It creates no invitation, invitation acceptance, receipt ACK or binding. A pending
ordinary invitation requires explicit acceptance or rejection first; a pending required
invitation requires exact-revision `accept-required`. Join cannot accept, release or alter
a service requirement. An already joined seat is a settled no-op. Leaving and joining
again creates a fresh interval without changing historical recipient snapshots or
obligations. Replay returns its original result even after leaving, archival or a binding
change; it never recreates membership. Archived threads require a member or service
owner to reopen them before a new join. Discovery and names confer no additional authority.

**A5a. Human seats do not owe ACKs.** The daemon classifies a recipient from its canonical open
binding when staging a send. A human binding gets the message through a priority-0 delivery row (A8) but no
receipt expectation, even when the sender requested an ACK; an unbound or agent bound explicit ACK
recipient keeps the existing expectation. A human lifecycle check-in waives every pending obligation already
owed by that seat, including obligations inherited from an earlier agent binding. It records a
durable decision cutoff and a bounded reconciliation job in the same decision. The job records
each receipt table's high water independently and sets the separate `ack_required=0` obligation
marker on retained pending rows; later agent mail stays outside those bounds. The receipt stays
physically pending as historical evidence, but its effective state is `not_required`; it leaves
pending, wake and overdue scans. No ACK, ACK actor or ACK provenance is fabricated. A later agent
binding cannot revive the waived obligation; messages addressed to that agent afterward can require
ACKs. Already acknowledged receipts retain their exact historical status and provenance. A person
may still explicitly ACK an older addressed receipt; that action is attributed `operator_human`,
but the system never demands it. Invitation acceptance, reads and message history are separate
from receipt expectations.

For an existing store, migration derives the last human check-in cutoff from recorded human
binding generations and seat availability decision sequences. An open human binding can waive
through the current decision sequence; a closed one stops at its own check-in. A pending send
published within a recorded human binding's time interval is also waived, including a send made
while that binding was temporarily unregistered and its availability provenance is absent. The
end of a closed binding is exclusive: mail published after it ends, including mail for a newly
managed launched agent before that agent's first availability decision, remains owed. Legacy
manifest rows with recorded `operator_human` recipient availability are waived as well. The
one time reconciliation marks waived physical and sparse rows and removes pending projections;
old warning events, receipt timestamps, and ACK provenance remain historical evidence. A send
at the exact recorded end time is assigned to the successor for this migration, because the
millisecond clock cannot order simultaneous decisions within that boundary.

Recovery and human waiver may close many warning conditions. Their canonical decision records
one durable close sweep with a frozen condition boundary, recipient decision cutoff, and membership
high water; budgeted workers publish one clear transition per condition. A covered condition is
logically closed for active-warning queries before its clear event is published. The captured
snapshot, rather than worker time, controls clear recipients. A new open in the same thread waits
for its prior marked clear to publish, so a blocked send can return `StoreBusy` and require a fresh
operation after bounded preparation cleanup. A sweep cannot clear conditions opened after its
boundary or claim that an unprocessed clear event was delivered.

**A6. Effective receipt deadlines.** New durable ACK-required sends freeze their duration
and original deadline at canonical committed send time plus that duration. This applies to
unbound, unregistered, unavailable and invited recipients; later registration, acceptance,
restart or rebind cannot restart the clock. Availability remains observed availability and
confers no new wake or receipt authority. Delivery rows (every priority, A8) and canonical human waivers remain
free of ACK obligations; only explicit ACK recipients owe one. The durable per-instance send-time cutover preserves every previously
running sparse deadline using the earliest canonical availability recorded before the cutover
and before retirement; stored running deadlines and terminal receipt provenance are preserved.
Previously dormant obligations derive their deadline from immutable send time and duration.

`PROTOCOL_VERSION = 10` guarantees `messages.send_time_receipts_v1` (`skew_guard` enforces exact protocol equality).
Sends without explicit ACK recipients are exempt. Completed retained compound
results and service journal records remain inspectable unchanged without new send effects.
Public ordinary CLI operation-status reads require a verified scope unavailable on that wire path,
so the client cannot recover an exact pending key's committed outcome through that command.
Ordinary commit-unknown CLI retries and service pending replays without locally retained completion
conservatively require the capability even if their original send may already have committed. Immutable request bytes, keys, digests and outcomes are never rewritten.

A receipt's effective deadline is the later of its frozen deadline and
the `extension_until` of the latest catch-up row for the receipt's (seat, thread). The daemon decides it (A2)
from catch-up state the seat itself entered through its accountable claim (a `summary` call that returned
work). The first entry, and any entry after a ready or superseded row, grants one p99 job duration;
re-entry after a stall grants nothing until a block is stored (the most recent row ended stalled and no
block for the thread was stored since), and a repeated call on an active row grants nothing. Otherwise it
is extended only by stored summary progress (each newly stored block, and the exit grace after a Ready),
never on heuristic evidence, so a stall and re-entry cycle cannot postpone a warning. Frozen deadlines are
never rewritten: they stay stored and displayed beside the effective one. Overdue classification, warnings, pending receipts and the soft-deadline poke use the
effective deadline.

**A7. Informational warning delivery.** Service notices, canonical built-in warning open/clear
events, and native ordinary-invitation rejection notices have separate delivery rows for their frozen
recipients. A rejection notice retains its native seat author, exact invitation source and reason;
its audience is the members at the rejection decision plus the rejecting seat, never later members.
Only the exact native warning backed by the retained rejection record is classified this way.
Historical info rejection events remain unchanged on replay. Rejection notices are passive for every
recipient: they create no wake, poke, receipt or ACK obligation. A committed check-in, or a
hook-pull harness's `DeliveryPullV2` page or a capable Watch presentation page, settles only the
bounded prefix of attributed events it carries to the exact checking-in or pulling binding:
the notice frontier and warning offer frontier are kept per binding, so another session's
check-in or lifecycle start neither settles nor resets them, and a binding's digest token names
that binding. The pull settles before it replies, for the connected top-level binding its claim
names; nothing is transcript-confirmed and no provenance is recorded. The pull's settle refuses
unless the carried notices are still exactly that binding's unoffered prefix. Check-in, Hook
and capable Watch share that binding's exact notice frontier: fresh allocation carries each
notice once per binding, while bounded recovery may restream the same frozen outbox token.
The pull's version includes the newest notice pending for that binding, so an unchanged reply
never hides one; notices never wake. A subagent binding never checks in and settles nothing:
its hook reads its own binding's digest (unread mail past its own cursor, notices above its
parent's frontier) and presents it with read-only wording, compared only with its own client-local
mark (a hint keyed by the binding key, never authority). A caller-bound inbox read decides its
warning cutoff and informational-notice view against the reading binding's own frontiers
(a subagent's against its parent's until it has its own), never a sibling's. Seat-level readers
(wake, receipts, an unbound inbox) follow the seat's newest open top-level binding, a connected
one first. The mod channel is held per connected top-level binding of a push-channel harness,
not per seat. A global decision watermark cannot settle uncarried events, including late attribution.
History and immutable operation results remain readable. A newly enrolled or reopened top-level binding's
notice frontier starts at the seat's highest offered frontier (as its cursors start at the seat maximum), and
so does a not-yet-enrolled session's digest (`seat_seed_notice_frontier`, one rule for both), so a restarted
session is not offered informational notices the seat was already offered (ht-y3iv). Accepted limit,
informational notices only: one offered to a session that then ended unseen is not offered to its successor.
A still-open warning condition (an open overdue-receipt, overdue-invitation or unavailable transition not yet
cleared) is never skipped this way: the seed stops below the oldest one, so the new session gets each open
condition once, with the notices after it. Concurrent bindings still each get every notice that arrives after
they enrolled. A successor occupant gets its own offers of later notices;
response loss can lose an informational offer after commitment, and so can a hook-pull injection
that the harness accepts but the model never sees (an agy `systemMessage` that silently misses;
notices are not transcript-confirmed, ht-7jh); an explicit operation retry
can present the retained result again. Delivery is neither invitation acceptance nor receipt ACK,
agreement, adoption or task completion. Logical publication tokens stay unchanged by projection;
an advertised read-only delivery hint lets hooks drain newly attributed and remaining notice pages.
Delivery is not a wake. A built-in transition wakes the affected seat of a still-open
condition (the hard-deadline backstop for the obligation that seat owes). An invitation deadline-missed
open transition also wakes its originally recorded native inviter under the same host, composer and mod
admission guards, including an inviter who left the thread. For native wake, an open origin-addressed
condition stops waking once its projected informational notice has been carried to the current binding
(a successor binding's notice seed still stops below open conditions, so a restarted session receives it
once), or, for a departed origin with no projected notice, once a native wake reservation has settled for
that condition frontier (pre-send refusals restore the frontier and keep retrying); the separate bounded
open-condition projection still retains channel/presentation relevance until canonical closure.
The open episode freezes its instance and original inviter address; historical
rows use only their exact canonical invitation-creation event's recorded inviter, never a current member
or later duplicate caller. Unknown historical/service/operator origins do not manufacture a native seat.
A still-open receipt deadline condition also wakes every canonical native seat author of its exactly
associated physical or published-manifest receipts, including authors who left the thread, under the same
native-wake settlement rule above (once carried to the current binding, or once woken for a departed
origin without a projected notice, native wake stops instead of looping on an empty inbox). The shared
thread/recipient condition retains one open event: later associations add derived origin addresses,
not new warning events or receipt provenance. The indexed origin projection persists for all associated
authors while any required, pending, unwaived receipt remains; settling a subset cannot withdraw another
author's warning. Final settlement clears it once, passively. Canonical closure alone removes these
addresses from the projection. Unknown and programmatic authors create no native seat address. Historical projection
bootstrap and deadline repair run in bounded transactional turns; durable warning discovery remains
independent of native wake admission, so composer drafts, active turns and host outages may defer
key submission indefinitely.
A clear remains passive. Apart from the canonical origin wakes above, transitions about another
seat remain passive for other observers and wait for the recipient's next check-in offer or
hook-pull page. Accepted limit: an idle member who is only a passive observer learns of another
seat's overdue or cleared obligation only when its pane next checks in or, on a hook-pull harness,
at its next turn-start pull. When
more than the bounded window of pending warnings or unoffered notices is visible, narrowing cannot rule
out an older waking notice (such as a service notice), so the wake keeps its unnarrowed answer and the
offer probe stays conservative: it may still wake, never silently drop one.
The same rule decides a live Claude mod channel's attention: the daemon counts only waking warnings in
the channel's attention fingerprint (with the same saturated fallback) and marks each other pending
warning `informational` in the inbox batch, so `watch` raises no `attention` line for it.

**A8. Passive delivery-row bookkeeping.** Every message carries an immutable delivery priority 0..=9
(default 1), frozen at send and independent of sender role, relay and human intent. Delivery rows
(`lazy_recipients`, the former "lazy" bookkeeping, now for every priority) are the bookkeeping of the whole
audience: each joined non-author audience member that is not an explicit ACK recipient gets one row carrying the
message priority, human seats included. Only an explicit non-human ACK recipient (`--require-ack SEAT`, or a service send's explicit `recipients`) gets a
receipt instead (D9); a human explicit recipient gets a priority-0 row, never a receipt, and a priority above 0
cannot be combined with explicit ACK recipients (the daemon refuses it, as it refuses a deadline without explicit
ACK recipients). Receipts, deadlines, overdue warnings and ACK obligations therefore exist only for explicit ACK
recipients; the old rule that every joined agent owes an ACK for an ordinary message ended. A priority-0 row-only
send keeps the send-time unavailable-recipient warning (sender feedback, not an obligation); a priority above 0
produces none. The one exception is a preparation staged before the upgrade (v0.11, every joined agent owed an
ACK) and resumed after it: when it already holds a receipt for a seat outside its explicit ACK set, its remaining
non-human audience members are staged as receipts too, so it publishes in that recorded shape and never as a mixed
audience of receipts and rows; a preparation staged after the upgrade never holds such a receipt. A pre-upgrade
preparation without explicit ACK recipients cannot resume at all (its frozen receipt duration no longer matches),
so it is discarded and restaged under D9. The recorded `delivery_mode` column is audit only, written `ordinary`
iff the send has explicit ACK recipients and `lazy` otherwise, and is never read for delivery decisions (the text
read annotation reads it only to omit the `[pN]` row of an `ordinary` message, whose ACK line or pre-upgrade mode
already marks it); an old client's modes map `ordinary` to
priority 0 and `lazy` to priority 1 (a request's own priority wins; its payload digest covers the priority only
when carried, so journaled old-shape intents retry unchanged). A delivery audience is frozen by canonical
preparation and publication; recipient identity is immutable, and its pending/displayed progress is monotonic.
A fresh local send additionally stages an author-seat passive row for sibling delivery,
without adding the author to its signed audience or ACK set (Independent lifecycle forks,
above). Publication and reconnect seed omit the exact sender binding from that row's
pending views. The unread predicate reuses its existing message-by-thread/sequence point
and display-mark point to exclude sender_binding_id; its keyed relation-probe envelope
is unchanged. Cursor display walks pass the sender's own rows without treating them as
unread barriers. Node schema 4 updates the two publication/view triggers; older binaries
refuse the upgraded store, while signed facts remain compatible with schema-3 peers.
Each open binding (session) keeps its own pending view of delivery rows (user decision 2026-10-14): a row is
pending for a binding until that binding displays it, by any display path (a completion, or a cursor-only
display: a full `body` read, an `accept` display, a hook page whose completion then failed), its cursor
passes it, or the binding ends. A binding's own reads (inbox, hook, accept, presentation) seek only its own
view, so a sibling's display never changes what a binding is offered and a sibling's undisplayed backlog
never costs it anything. A view is held only by a connected binding (any role; a subagent reads its own stream). Every disconnect (a
process exit, superseded, an end event such as a session end or a subagent stop, seat retirement or unresolve,
replaced, migration) drops the view in the disconnecting transaction, and publication writes it no rows while it
stays disconnected, so a disconnected binding costs only its cursors and display marks; when it reconnects (a
plain call after a process exit, or a lifecycle check-in such as a resume, a re-adoption or a reopening) its
view is re-seeded, at a cost proportional to its own backlog, from its own cursors and display marks, so it is offered
exactly the rows it has not displayed, whatever a sibling displayed meanwhile. The seed is complete because an
open binding has a cursor in every thread its seat has joined (the V32 backfill, `read_cursors::init_for_new_binding`
at enrolment, `read_cursors::init_for_join` and `init_for_direct_accept` at every join; pinned by
`a_held_binding_has_a_cursor_in_every_joined_thread`): it walks only the messages past each of the binding's
cursors, the one cursorless readable scope (a pending direct-pair invitation) and the seat's legacy rows
(`SEED_BINDING_VIEW_SQL`, `src/store/lazy_delivery/mod.rs`, ht-yha.67), never the seat's delivery history. A change
that lets a binding join a thread without a cursor must extend the seed in the same commit. No seat-level view reads a
disconnected binding's view: the wake frontier and discovery, the seat inbox filter, the digest's pending
count and the mod fingerprint, kick count and stall rule consider connected top-level bindings only (plus
legacy seat-pending rows; the wake frontier and discovery also read a dormant binding's unread rows from the
seat's pending rows, A4 *Wake*). The seat-wide `displayed` mark (set once no top-level binding that still owes the
row, connected or disconnected by process exit, finds it unread) is kept only as the join frontier's "no
completion has displayed" fact below and the binding-less completion state; no delivery or wake decision reads
it (the served-in-turn recheck asks the woken binding's own cursor and marks). Accepted limit: a disconnected binding
whose process still calls without reconnecting (a superseded session's stale process, say; plain calls never
reconnect it) sees no delivery rows in its own reads until a lifecycle check-in reconnects it.
Already addressed rows survive leaving, retirement and archival, with no transfer to another seat.
Undisplayed rows (`state` still `pending`) past the seat's furthest cursor when it joins become seat-pending
(join frontier, below).
Unpublished rows are invisible and may be discarded in bounded cleanup; published progress is retained.
Delivery rows create no receipt, deadline, ACK evidence, wake attention, wake, poke or automatic adoption,
except that a row whose priority the seat's current nudge threshold admits (priority <= T; every priority when
T < 0; the legacy `wake_on: all` is T = -1, `nudge` is T = 0) wakes an idle seat (wake eligibility only; still no
receipt, digest attention or poke). The threshold is read at every wake decision, never frozen at send.

Only the caller's default text inbox, a standard native hook, a push-channel mod or a hook-pull harness's hook, as below, may claim completion after complete contiguous body output has
been written and flushed. The completion handler validates the current canonical caller binding (A2) and
exact published addressed message IDs in its deciding transaction: top-level or human bindings complete
seat/own delivery rows (clearing seat-wide `legacy_pending` / `displayed` state where applicable) and
settle owned `TopLevelOfSeat` or `Session(self)` receipts (`binding_owns_receipt`); writable subagent
bindings complete only their own binding view (`binding_pending_rows` / `binding_row_displays`, never
seat-wide `legacy_pending` or `TopLevelOfSeat` receipts) and settle strictly their own `Session(self)`
receipts (on text `inbox`, hook-context harnesses, `agy` `DeliveryConfirm`, or `opencode` synthetic
injection; never Pi `TurnStart` stdout). JSON, machine, explicit-seat reads, history, bodies and summaries remain
read-only for Lazy completion. A complete successful own text body display may separately advance only
the calling binding's read cursor, as specified below; it is not Lazy completion or a receipt ACK.
A binding's display of a message that stays above its cursor (delivery order is (priority, deadline, decision), the
cursor walks message sequence, so a message can be shown before a lower-sequence one) is remembered per
binding (`binding_row_displays`, written by the one cursor-advance function for every display path, top-level
completion and `AdvanceCursors` alike), for delivery rows and receipt-bearing rows the seat receives alike (ht-yha.63):
every binding-level unread and pending predicate (`UNREAD_EXTRA` included) excludes a marked row, the
display walk passes it, the mark is dropped once the cursor passes it, and a successor binding inherits the marks
of the cursor it inherits. Marks are the binding's own display bookkeeping, never evidence about another binding,
and confer no receipt, ACK or wake authority; a bookkeeping failure still leaves the row offered again (at least once).
A top-level agent's text `accept` (and `accept-required`) output is that same default text inbox
display, thread-scoped (ht-br0): after the accept result was written and flushed (with a live mod channel,
only after the channel grace below has run out), it reads one `InboxBatchV2` page of the caller's own stream restricted to the
accepted thread's unread delivery rows of every priority (`InboxQuery.thread`, guaranteed by `PROTOCOL_VERSION = 10`; no ordinary, receipt,
invitation or warning row). The thread scope only narrows the unchanged lazy eligibility (the binding's own
cursor/scope branch and the top-level legacy-pending branch); it never admits a row the unscoped text inbox
would not show that binding. It narrows it further to rows below the binding's first ordinary walk stop in
that thread: the first receivable ordinary message past the binding's cursor that the binding has not
display-ACKed (`read_cursors::first_ordinary_walk_stop`, where the display walk below stops when a display
shows no ordinary row). So every row the page shows whole is passed by the binding's own walk, and no later
hook, `inbox` or channel offers it to that binding again, when the page holds the lowest-sequence unread lazy
rows below the stop. The page is ordered by lazy ordinal (assigned at preparation) and the walk by message
sequence (assigned at publication); with concurrent senders the two can disagree, and a page cut by its bounds
may then leave a shown row above the binding's cursor, offered again (at least once, as the plain text inbox); lazy rows above the stop stay in the binding's own
stream and are shown once, with the ordinary rows, by its next hook or `inbox`. A claim that names no binding
of the seat gets no scoped row. It writes and flushes the page, then advances the binding's cursors and
completes the lazy rows it showed whole exactly as the text inbox does, under the same claim (via none; no new
provenance). The accept is already committed and its result and exit status do not depend on this display; a
failure leaves the rows to be offered again by the next hook, wake or `inbox` (one diagnostics line when the
page was already shown; a bookkeeping step that did succeed is kept, so the line asserts no pending state). While a mod channel is live for the caller's binding, the accept first gives the channel a
bounded grace (2 s from before its first peek, 100 ms peeks; every peek's call budget is capped at the
grace's end and at the caller's own budget, and no peek starts after it, so slow reads cannot extend the
wait): it re-reads the scoped page read-only (no display, no bookkeeping) until
every row of its first read has been completed by the channel (`watch ack --via append`, which runs the same
walk), and then shows nothing; a peek refused inside the grace also shows nothing (the rows stay with the
channel). When the grace runs out, including a peek cut off by its end, it shows and completes the remaining rows itself as
above; a channel append that lands later may repeat them in the transcript (at least once; the channel's ACK
then finds them `already_settled`). A JSON, `--machine` or `human` accept and a subagent show no rows and
complete nothing; an `accept` retry presents only its retained result. Local display journals are cooperative hints, never authority. Completion is idempotent
presentation bookkeeping: it records no ACK actor, receipt provenance, timeline ACK, agreement,
instruction adoption, task completion or proof of model consumption. Partial output and changed
bindings cannot manufacture complete display. Frozen completion retries preserve their original full
caller claim, harness and intent scope through submission and local cleanup. These same-user cooperative
limits are deliberate; no adversarial execution verification is added.

A push-channel mod (today the bundled Claude mod) is a second completion source: it completes lazy rows it appended to the transcript
(`watch ack --via append`), decided by the daemon against A2 under the same checks as the mod delivery ACK
(A5) under the `cooperative_mod_delivery` claim "appended to the transcript" (no per-row source is stored). Like inbox
completion it is presentation bookkeeping (no ACK actor, adoption or proof of consumption).

A seat whose nudge threshold (A5) admits a row's priority has that row promoted for push-channel delivery: the daemon marks such a
row `wakes`, computed against the seat's current threshold, in the inbox batch, and the mod delivers it as a `message` line with no ACK to run, marked `wakes`
on the watch line so the mod still wakes an idle session for it (a `message` line with no ACK and no `wakes` is
mail another binding already settled: appended, never an idle wake). The daemon still
creates no receipt, deadline or wake for it. The mod may complete a promoted row delivered via `context` or
`submit` (`watch ack --via context|submit`); the daemon completes it as a lazy row (a lazy-mode id completes
regardless of `via`), decided against A2 under the same checks as above. The mod's completion is the
cooperative claim that the row entered the model's context through the mod (`cooperative_mod_delivery`), carried
by the request; the daemon stores only the row's `displayed` progress and no per-row source. Like every lazy completion it is presentation bookkeeping: no ACK actor,
adoption or proof of consumption.

A standard native hook (SessionStart, PreToolUse on any tool, Codex or Claude UserPromptSubmit, a due top-level Codex
Stop or qualified turn; subagent hook-context events strictly for the child's own `Session(self)` receipts and own
`ds<10>` stream, never Pi `TurnStart` stdout) is a third completion source. A Codex Stop presents only when the daemon
answers `TurnEndDue` true for the session's claim (an item that would wake the seat idle; decided against the
canonical view, A2), at most once per turn (`stop_hook_active`), and its context reaches the model as the turn's
continuation prompt (a user-role hook prompt), not as developer context; the claim is the same. Accepted limit: the
completion follows the hook's flushed stdout, as for every hook, so if Codex discards the block (another matching
Stop hook returns `continue: false`, which overrides every block), the shown rows are completed and their in-turn
offer withholds the idle wake although the model never saw them. Once Codex accepts the block it records the prompt
in the conversation before sampling again, so a later interrupt leaves it for the next turn. Confirming the
continuation from the rollout at the next hook would close this; until then a co-installed Stop hook that ends turns
with `continue: false` defeats end-of-turn delivery for the items it shadows. Only a digest the hook explicitly requests (`AttentionDigestQuery.lazy`)
reports pending lazy rows and a lazy token key, so a lazy arrival moves the hook's change marker; the wake
frontier, wake candidates, prompts, pokes, deadlines and warnings never read delivery rows, except that a seat
is woken for its own rows its nudge threshold admits (wake eligibility only, above). When the hook
presents (marker advanced, or a lifecycle check-in) and no mod channel is live, it reads one bounded
read-only v2 inbox page and places only complete items in the bytes its ordinary context leaves under the
context bound. After its stdout was written and flushed, and the adapter reported that the output carries
context, it submits exactly the lazy IDs shown whole and exact
existing receipt candidates in a separate optional list with `CompleteInboxDelivery` under the registered
execution's canonical claim and the `cooperative_hook_context` claim (`via: hook_context`). The daemon
decides it under the same checks as inbox completion (A2). The claim is that the hook emitted the body as
context, not that the harness ingested it or the model read it. Complete receipt candidates settle
through the common canonical receipt writer with `cooperative_hook_context` action provenance;
ordinary sends without receipt obligations create none. Receipt-only completion is valid; lazy IDs
are never synthesized. Empty/omitted receipt lists retain the historical lazy-only behavior. A hook that ran inside the
occupant's turn (a tool boundary, or a turn start that checks in the same way; never a lifecycle check-in,
after which the session may sit idle) marks its cursor advance `in_turn` (ht-705, guaranteed in `PROTOCOL_VERSION = 10`) and names the invitations it showed: the daemon then records in
`in_turn_offer`, for the displaying top-level binding, each displayed message whose seat receipt is still
pending and each named invitation still pending for the seat. That record is wake eligibility only, and
it is per binding (delivery contract rule 4: served in-turn, so no idle wake is owed to that binding):
the wake candidate skips the seat's pending receipts (and, separately, its pending invitations) only when
every one of them is recorded for every binding a wake could reach (each connected top-level target;
with none, the seat-level binding), and the dispatch recheck refuses the prompt to the one binding it
reaches when that binding is served (A4 *Wake*, *Served in-turn*). It settles nothing: no ACK actor or
provenance, no acceptance; the receipt or invitation stays pending, listed by `inbox` and subject to its
deadline. A newer unshown item, an unserved sibling or new occupant, or a lifecycle check-in of the binding
(which clears that binding's records only) makes the wake owed again. Warnings need no record: the check-in that carries them already advances the binding's warning
offer frontier. It writes no
local journal record. A failed or unknown completion leaves the rows pending and they are shown again (at least once).
A hook-pull harness's standard hook never reads an inbox page or makes this claim: its lazy rows complete only
through `DeliveryConfirm` (`cooperative_hook_delivery`) or the caller's own text inbox; the daemon refuses
`via: hook_context` from a hook-pull binding. So on a hook-pull harness only `cooperative_hook_delivery`
applies, never `cooperative_hook_context`.

A hook-pull harness's hook is a fourth completion source: it completes lazy rows whose frame header it found in the
binding's own `transcriptPath` (`DeliveryConfirm`), decided by the daemon against A2, restricted to ids offered to that
binding generation (top-level, or subagent strictly for own `ds<10>` lazy rows and own `Session(self)` receipts), under
the `cooperative_hook_delivery` claim (no per-row source is stored). Same presentation-bookkeeping limits. It is the only hook path that completes a hook-pull binding's lazy rows.

**Per-binding read position (`AdvanceCursors`, `InboxQuery.claim`).** An inbox read that carries the caller's
claim is that binding's own stream: for a top-level binding, the messages of the seat's joined threads and own `ds<10>`
pairs past the binding's cursors, the narrowly admitted current direct-invitation Lazy stream below, plus the seat's open
invitations, its owned pending ACK obligations (`binding_owns_receipt`) and the seat-wide pending pre-join lazy rows
(join frontier, below); for a subagent binding, by default only its own `Session(self)` receipts and unread messages in
its own `ds<10>` pairs (general seat mail is opt-in via `--include-seat-mail` and never settles seat receipts). A display moves only the displaying
binding's cursors, with the exact message IDs it showed whole. The command is decided in the daemon against
the canonical view (A2) and resolves the claim to its own binding like any plain cooperative call (it may
enroll). Any binding (subagents included) may send `AdvanceCursors` for its own stream, because it changes no seat-wide state: it records no ACK
actor, creates no receipt, settles no obligation and attributes no action (never shifting top-level cursor seeds). Its `in_turn` form (a top-level
standard hook's in-turn display, above) adds only the binding's `in_turn_offer` rows, which affect wake
eligibility and nothing else; a subagent's or a non-in-turn advance records none, and only the `in_turn`
form may name invitations. A cursor never moves backwards,
never moves past an unshown message the seat can receive except at a join and a resumed fast-forward (both
below), and a read never enrolls. A client that fails to
send it only causes redisplay (at least once). Only an owning binding's display ACK settles its receipt
obligation (`TopLevelOfSeat` by an eligible top-level binding, `Session(B)` strictly by `B`); other bindings see a settled seat message marked settled. A full text `body <id>` read
is such a display (ht-54r F1; a `--json` or `--machine` body read, like a machine inbox read, is read-only and
moves nothing): when the written chunk reaches the end of the body and the read began at byte 0
or followed the body's own continuation, the CLI sends that one id in the calling binding's `AdvanceCursors`
(any role; a subagent moves only its own cursor). So a message delivered truncated, whose mod or hook
settlement is refused, no longer holds the binding's cursor once it is read whole. A partial read (a chunk
short of the end, or a read from an explicit offset past 0) moves nothing, and neither the read nor an
explicit `ack` settles or moves anything else: an `ack` carries no display, and a message the binding read
whole was already passed by that read. The walk also counts as displayed a message whose seat receipt this
same binding display-ACKed (`ack_binding_id` is the walking binding and the ACK observation carries
`action_provenance`, which only display settlements write: text-inbox display, native hook context,
mod or hook-pull delivery),
so a later message shown whole while the cursor was held behind a truncated one is passed together with it.
Another binding's ACK and an explicit (non-display) `ack` are never such evidence. Accepted limit: a
continuation chain begun at an explicit offset counts as whole (the continuation does not record where the
read began).

**Direct Lazy readers during an invitation.** An exact published Lazy recipient in an immutable
canonical pair may be read before acceptance in any active invitation episode, not only the first.
For a binding without its own cursor and an unjoined recipient, admission requires the exact pair
endpoint/instance, a nonretired seat, current voluntarily invited membership, and its exact pending
invitation by `(thread,seat,episode)`. Only messages published after that invitation's immutable creation
decision enter this cursorless stream. Retained `lazy_recipients.state` is not modern binding unread
authority. Existing own cursors retain their addressed unread stream, including earlier episodes and
A8-retained work after leave, retirement or archival; the new episode boundary never raises them.
Joined-reader and frozen legacy-pending rules remain separate and unchanged.

Canonical pair writers make this a bounded current-episode decision. Native, operator and ordinary
service invitations reuse an active voluntary invitation rather than create parallel active episodes.
Rejection clears that episode's voluntary invited marker even if raw invited/pending states remain.
Pairs cannot become service-owned, Required invitations require that ownership, and requirement release
is the only invitation-cancellation writer. Thus exact current pending invitation plus voluntary invited
membership excludes canonically rejected/cancelled pair episodes; future writers must preserve this
implication or revise the predicate and its counted work. This is not a claim about hand-edited stores.

The invitation creation decision is the publication lower bound, not a thread cursor value. When a
cursorless reader needs a baseline, resolve the invitation's actual timeline event using at most three
UNIQUE event-key points: `invite:<id>`, `operator_invite:<id>` and `service_invite:<id>:ordinary`.
Validate instance, thread, kind, source invitation and decision ordering; choose the earliest valid
thread sequence among these fixed results. A current duplicate Ordinary ServiceInvite returns the
original invitation without appending another event. Missing or conflicting event authority is an
error, never a guessed zero/head/timestamp baseline or an invitation-history scan.

An exact currently eligible full display may use this event sequence as a virtual baseline in the
common cursor walk, through both own `AdvanceCursors` and existing logical Lazy completion entry points.
Only resulting progress beyond the virtual floor is persisted; an earlier unshown current-episode
receivable message still blocks progress. Existing cursors start unchanged. A query, partial/failed
output, machine read, arbitrary message ID or physical V2 presentation confirmation cannot establish
that baseline. A delayed older-episode display cannot borrow a newer invitation floor. Existing explicit
published-ID completion authority is preserved with its existing baseline/gap rules where the new
current-episode baseline is inapplicable. Cursor scope is not evidence that older mail was displayed;
Lazy completion remains presentation bookkeeping with no ACK, adoption or participation effect.

Accepting this exact active direct invitation preserves every existing own cursor and inserts missing
open-binding cursors at the event floor, never at the thread head. Capture the floor in the deciding
transaction before changing membership; acceptance is not display. In the existing open-binding fanout,
invalidate each affected binding's reader exactly once even if its cursor did not change: joining also
makes settled addressed ordinary direct messages above the retained baseline newly readable. This
mixed ordinary/Lazy consequence is intentional because they share a cursor. The helper uses exact
current binding/seat scope and two fixed Hook/Watch consumer points, increments only matching existing
private passive-generation/content-version counters, and preserves carry, token, partial body and
parked progress. No consumer-history scan or sibling substitution is allowed. Checked overflow or any
failure rolls back invitation, membership/interval, cursor and all tentative private writes together.
Historical accept replay neither reseeds nor invalidates again. General Join and nonpair acceptance
retain their head policy; no new binding fanout occurs at publication or reading.
The accepting top-level binding's own text `accept` then shows its own unread delivery rows (any priority) of the pair
above that floor in its output (A8, ht-br0) and completes them as its text inbox would: only that
binding's cursors advance, and each sibling binding keeps its independent own stream (no seat-wide
settlement, no legacy-pending marking). Lazy and ordinary rows share that one cursor and the page carries
no ordinary row, so it shows only the Lazy rows below the binding's first ordinary walk stop (A8); the Lazy
rows above it stay in the binding's own stream and its next hook or `inbox` shows them once, together with
the ordinary rows (pinned by
`text_pair_accept_shows_each_lazy_opening_row_once_across_accept_and_hooks`).

A new binding while the invitation is pending can independently receive that episode's addressed work,
even if a sibling displayed it. A new binding after acceptance retains normal joined-thread seat-maximum
or head seeding. These rules do not rewind historical cursors already advanced by prior join or genuine
display, and do not claim to recover historically skipped bodies. Existing explicit lifecycle
fast-forward remains the separate accepted Lazy limit described below. No binding-birth heuristic,
autoaccept, receipt provenance, new schema or deadline is inferred from this reader exception.

For private ordinary presentation only, an intact captured modern Lazy continuation whose current
reader scope has become inapplicable may retire its exact private body/ordinal instead of blocking
later episodes. Exact message/instance/Lazy mode, published addressing, captured publication/range,
canonical binding, and the assembler's matching ID/offset or skip-body state must validate first;
missing/corrupt authority remains an error. This retirement requires `legacy_pending=0`: modern-scope
failure alone never discards the independent top-level legacy-pending branch. Public continuation
remains strict. Advance only that captured Lazy ordinal, clear only its matching body/prefix, and
charge one existing physical candidate visit plus three scope probes once. Preserve the frozen scan
version/passive-generation/publication/ordinal capture so that finishing the old scan allows the next
normal quantum to observe newer publications. Preserve unrelated carry, token, parked state and logical
offer stamps. Retirement creates no canonical Lazy completion, deletion, receipt, ACK, read cursor,
acceptance or display evidence; any failure rolls back private progress. Existing private work caps
remain unchanged, with no history scan, event lookup or new durable state.

**First-contact stats and fast-forward.** Two bounded, informational summaries ride on the response that
creates or resumes a binding; neither is authority and neither writes a receipt. The lifecycle check-in that
*enrolls* a binding carries per-thread history counts (at most 8 threads and one count, no summary text), once;
an inbox read of a session the daemon has not enrolled carries the same counts and enrolls nothing (the CLI's
following `AdvanceCursors`, possibly empty, enrolls it). A lifecycle check-in that *reconnects or reopens* an
existing binding whose unread backlog exceeds one ordinary inbox page jumps that binding's own cursors to the
thread heads and reports the gap per thread. Apart from the join frontier (below), this is the one place a
cursor passes unshown mail the seat can receive; it is decided in the daemon in the check-in's transaction, never on enrollment, a plain touch, a plain-call reconnect or a
supersede-induced disconnect (the superseded binding's cursors are untouched until it itself resumes), and it
moves only the resumed binding's cursors. The seat's still-pending ACK obligations are not cursor-bound: the
inbox keeps listing them until they are settled, so a fast-forward never hides or settles one, and a subagent
binding's fast-forward moves only its own cursors. Accepted limit: a binding a plain call reconnected is
already connected when its own lifecycle resume arrives, so that resume is not a reconnect and does not
fast-forward. The limit covers only a binding a plain call reconnected after a process exit.

**Join frontier and pre-join lazy mail (ht-8y9).** Except for the exact active direct-invitation
acceptance described above, every transition of a seat into Joined (`accept`,
`accept-required`, `join`, thread creation and a direct pair's Ensure for its caller) runs one
deciding-transaction step, `read_cursors::init_for_join`, in this order:

1. *Seat-wide pending population.* Every `lazy_recipients` row of the seat in that thread whose published
   message's sequence is greater than the seat's furthest cursor there (the highest cursor any binding of the
   seat holds in the thread, open or ended; 0 when none) and that no completion has displayed (`state` is
   still `pending`) is marked seat-pending (`legacy_pending`, the same flag rows carried from before V34 use).
   So a row displayed out of order while a cursor was held behind an undisplayed one (a truncated delivery)
   is never shown again after a join. Nothing else selects the population: not membership intervals and not
   when the row was addressed. These can include retained direct-send target rows reached by a generic Join, plus joined-era
   rows no binding has passed yet. Exact active direct-invitation acceptance uses its own event floor
   instead and does not mark this seat-wide population.
2. *Join-head frontier.* Every open binding of the seat, any role, gets a cursor at the thread head; a higher
   cursor it already has is kept.

A seat-pending row is unread for every top-level binding of the seat whatever its cursor (the lazy predicate's
legacy branch, not membership-gated), and it counts as seat-level unread lazy mail (digest; wake only for a row
its nudge threshold admits, A8). The first completion that displays it clears the flag for the seat. A completion from a
matched top-level binding advances only that binding's cursors: a sibling top-level binding then gets no copy
of it, even though its own cursor never moved. A completion matching no open binding (the pre-binding legacy
form, which completes for the whole seat) advances the cursors of every open top-level binding of the seat. A
subagent binding never sees a seat-pending row (the branch requires `top_level`) and, like every subagent,
cannot complete one; it sees only mail past its head cursor. A binding enrolled later sees still-pending rows
if it is top-level. On a generic `accept` or `accept-required` (not the active direct-invitation
exception), the accepting top-level binding's own text `accept` displays the joined thread's seat-pending lazy
rows in its output (A8, ht-br0), so that completion clears them for the seat as above and the accept itself is
the first opportunity, with no later hook needed. Messages with explicit ACK recipients are not part of this: one
addressed to the seat before it joined (an ACK request to an invitee) is a pending receipt from publication, listed
with the seat's ACK obligations until settled and never re-offered through the cursor stream after the join,
because every cursor starts at the head. A bare `--nudge` (p0, no `--require-ack`) makes no receipt (D9): to a
pre-upgrade pair's pending invitee it is a priority-0 delivery row, readable through the pending-pair read scope
before the accept and then pending like any delivery row (A8). That pending-receipt path is an agent seat's; a
human seat's receipt is waived, and the join frontier gives a human seat's pre-join ordinary messages no separate
path (unchanged from before ht-8y9).

A rejoin follows the same rule: an older sibling's cursor rises to the head, past joined-era mail another
binding of the seat read or passed (lazy rows at or below the seat's furthest cursor are not marked; ordinary
ones keep only their seat-level receipts). The furthest cursor need not come from a display: a resumed
fast-forward, an ended binding's cursor or a subagent's `AdvanceCursors` can set it without completing any
lazy row. So only undisplayed lazy rows past the furthest cursor are guaranteed to survive a join (marked
seat-pending); an undisplayed lazy row at or below it is passed by every binding. Example: A fast-forwards past
unshown lazy rows 1..50 while sibling B is at 0; after a leave and rejoin rows 1..50 are not marked and B rises to
the head, so no binding sees them.

## Cross-node sync (2026-10-14, ht-5fr)

Nodes share one thread space by exchanging signed facts (spec: root design, sections 1, 4-10 and 12; subspecs
node-identity, fact-kinds, peer-link, incarnations). The model stays cooperative and same-user: the checks below
are consistency guards against bugs, version skew and accidents, never adversarial caller verification (see the
Abstract). They add no new way for a caller to prove who it is.

**N1. Node identity and key custody.** A node's identity is an Ed25519 key in `<state_dir>/node/node.key`: exactly
32 raw bytes, mode 0600, owned by the daemon's user, a regular file. It is created once (no-clobber, never
rewritten, truncated or regenerated) and `node_uuid` is derived from its public key. The daemon refuses to start
when the key is missing while a store exists, when the key is unreadable, has wrong permissions or length, or is not
a regular file, and when the key and the store's `local_node` disagree; it never repairs or recreates a key next to
an existing store. Losing the key makes a new node (new key and new store); the old node's seats stay remote seats
of the old node (N5). `node.json` is derived, hint-only data and never authority: client-local files and hints never decide identity (A2).

**N2. Origin signatures are verified by every receiver.** Every journal entry carries its origin's signature over
its canonical bytes and a hash chain. Every receiver verifies signature and chain before storing or applying an
entry, whatever link or relay delivered it; a hash or signature failure rejects the batch and counts against that
source. A relayed entry is trusted exactly as far as its origin signature, never because of the node that relayed it.

**N3. The author's view decides.** A2 applies on the authoring node: the command that authors a fact is decided
there, in its deciding transaction, against that node's canonical view. Receivers apply signed facts as given:
no handler rejects a fact because of the receiver's local membership, archive, eligibility or host view (the
author's view decides, never the receiver's). A receiver-side rejection exists only for the consistency guards of
N4 and for malformed or constraint-violating facts. Materialized remote facts carry the provenance
`replicated_from:<node_uuid>` (A3); the authoring node's own provenance travels inside the fact, and attribution
columns are never replicated.

**N4. Origin authority.** A receiver rejects, as `failed` (counted as processed, visible in `sync unapplied`, and
replayable with `sync unapplied replay`), a fact whose origin is not the kind's authorized author (fact-kinds
section 17):
- the seat's home node for the seat-scoped kinds (`seat.*` retirement via `seat.retired`,
  `seat.retired_reversible` and `seat.unretired`, `membership.*` i.e. `membership.joined` and `membership.left`,
  `invitation.answered` for the invitee's seat, `receipt.settled` for the receipt's seat, and
  `receipt.session_settled` v1 for the session receipt's seat, `creates = m<id>/s<id>/b<id>`,
  `needs = [m<id>]`, held kind alongside `receipt.settled`);
- for `invitation.created`, by its issuer kind (`inviter_kind`): a `seat` invitation names its inviter seat and
  is authorized only from that seat's home node; a `service` invitation (a registered service author) or an
  `operator` invitation (an operator command) names no inviter seat (the inviter is optional and, if present,
  ignored for authority) and takes its authority from the signing origin node, which also owns its deadline and
  overdue decision (`invitations.origin_node`). `invitations.inviter_seat_id` is set exactly for `seat`
  invitations (amended 2026-10-15, main v1 reconcile §4);
- the author seat's home node for `message.sent` (including additive optional `sender_binding`, omitted when `None`
  and ignored by `v5` peers) and `message.sent_session` v1 (carrying `TopLevelOfSeat` and `Session(B)` obligations
  or cross-seat `ds<10>` sends, keying `send_manifests.suppressed_seats` by `seat` vs `seat/binding`, and preserving
  `wake_eligible = 0` on passive parent copies for child-only shared-thread ACKs and subagent `ds<10>` rows so
  parent/sibling panes never wake at any threshold). Accepted limit (ht-5fr.43): a replicated `message.sent` or
  `message.sent_session` is applied
  with its author's audience as signed. The applying node checks that the origin is the author's home node and does
  not re-check the author's membership or the recipients' membership against its own view, because membership
  converges asynchronously and apply is order-independent (root §3, §6). A misbehaving home node can therefore
  deliver its seat's message to any seat of another node, including a non-member; the delivery carries the true
  author and `replicated_from:<origin>` provenance and never a local binding. Accepted limit (cooperative same-user
  nodes);
- except a handoff `message.sent` that embeds a sender block (`handoff`, N15): it is authorized from the home
  node of its single ACK recipient, in the 1:1 pair thread of author and recipient, when the block's signature
  (domain `HTHOFF01`) verifies under the genesis key of the block's `sender_node`, that node is the author's
  replicated home node, and the payload repeats the block's message id, author, role, body, priority, ACK
  policy and deadline, with every field the block does not carry at its default (no human relay, no recorded
  human intent). Every input is in the fact or replicated identity (never `peer_requests` or the sender's
  ledger), so every node decides it alike. A node that cannot verify (older software) marks it `failed`; it is
  replayable after upgrade (best effort);
- the creator's home node for `thread.created`;
- the home node of either pair seat for `thread.direct`, and (`EitherSeatHome(seat_a, seat_b)`) for cross-seat
  `thread.direct_session` v1 (`creates = ds<10>`, `needs = [seat_a, seat_b]`, distinct seats, at least one concrete
  session endpoint, ordered endpoint IDs, zero `memberships` rows, min-register `(created_hlc, created_node)`
  convergence; same-seat `ds<10>` pairs stay local-only `journaled = 0`);
- for `seat.created`, the node whose tag the seat ID carries: the ID's tag is one the origin has held (from its
  initial tag up to its current retag step), so a seat minted under the origin's pre-retag tag still passes.

A 1:1 pair's auto-join keeps this rule (amended 2026-10-15, main v1 reconcile §2): pair creation joins both
reserved seats (A5 "Automatic pair reservation"), but no node authors another node's seat's join. The creating
node authors its own seat's `membership.joined` (and its local peer's, when both seats are local); a remote peer's
home node authors the peer's `membership.joined` when it applies the pair's `thread.direct`, only for a local,
non-retired pair seat with no membership row in that thread. The join's optional `actor` (the pair creator) only
fills the derived event's `actor_seat`, kept when it is one of the pair's two seats; it confers no authority and
never causes a refusal. Until the peer's join arrives, the creator's node addresses the peer in its sends to the
pair as a member whose auto-join is pending, and lists it as joined only once that join applies there.

`thread.register` and the `node.*` kinds are authored by any node. A `thread.register` may name its acting seat (`actor`, written as the event's `actor_seat`): a node names only one of its local seats, and an applying node keeps a replicated actor only when that seat's home node is the origin, else it materializes the change with no actor; the fact itself is never refused for its actor. A re-issued fact keeps its original origin and
passes. This is a deterministic consistency guard on replicated identity against buggy or version-skewed nodes: it
compares the origin with replicated identity that every node holds identically, so every node rejects the same
facts. It is not adversarial verification (a node holding another node's key is out of scope, see Accepted limits)
and not a view check (it never rejects a fact the authorized author was entitled to author).

**N5. Remote seats.** A seat is never moved, merged, or retired on heuristic evidence. A seat's home node never
changes. A remote seat is retired only by its home node's `seat.retired`; observation, reconciliation, liveness
and retirement-by-observation never touch it, and a forgotten or gone home node never retires its seats. Remote
seats are not occupiable: a claim, a binding open or connect, a check-in or an operator action naming a seat whose
home is another node is refused with CallerUnverified "cooperative seat is not local" (enforced by ht-5fr.2.6
through `seats::is_local_seat`). So no action is ever attributed on this node to a remote seat, and no fact is
authored for it except a signed handoff message (below). Delivery rows, wakes and deadlines are created only for local seats; the sender's node owns the
deadline and overdue decision for an obligation it authored. For a handoff message (N15) the deadline and overdue
decision belong to the block's `sender_node` (`messages.deadline_node`), not to the authoring node: the sender's
node records the obligation under the request id when it sends the request (`handoff_obligations`) and links it to
the message when that message applies there; its clock anchors the deadline (`requested_at`). Until the in-thread
warning can be written (the recipient seat known and the pair thread held on the sender's node), an overdue handoff
is raised to the author's own seat as a seat-addressed alert; after that, in the pair thread. The recipient's home node authors that one message for the remote sender seat as signed (N15);
no other fact is authored on a node for a remote seat. A seat's nudge threshold is node-local: only the
seat's home node stores and reads it, the wake decision for a replicated message is made there against the
message's replicated priority and the seat's current threshold, and setting the threshold of a remote seat is
refused like any other action naming it (amended 2026-10-15, main v1 reconcile §1.1). Catch-up extensions exist only for local bindings, so a remote recipient
mid catch-up can be reported overdue earlier than a local one would be (accepted limit). Remote session bindings
(`occupant_bindings`) are node-local and never replicate: authoring any cross-node `ds<10>`, remote `Session(B)`
receipt, or send on a cross-node `ds<10>` requires the destination seat's home node to be reachable on a live direct
link advertising both `session.msg.v1` and `addr.session.v1` and reporting any targeted concrete remote session as
eligible (failing fast against `v5` or unlinked peers and returning `session_disconnected` naming the parent seat for
disconnected or ended remote children, without authoring parked journal facts), while pane-level `TopLevelOfSeat`
messaging (`d<10>`, `message.sent` v1, `receipt.settled` v1) remains ungated across `v5` and `v6` peers. Any `v5` peer
that receives `thread.direct_session` v1, `message.sent_session` v1, or `receipt.session_settled` v1 from a mesh peer
parks the whole signed fact as `parked_unknown` (never downgrading a child receipt to a parent seat obligation), relays
the raw entry unchanged, and converges causally through startup `parked_unknown` / `parked_dep` replay upon upgrade
(ht-aulh).

**N6. Peer identity binding.** A link handshake is refused with `auth_failed` when SHA-256(hello pubkey)[0..16]
differs from the node_uuid the peer claims, and also when a genesis pubkey is already recorded for that node_uuid
and differs from the hello pubkey. The first rule is enforced by the handshake (ht-5fr.5.2), the second by the
post-handshake check against the held logs' genesis keys (ht-5fr.5.5). A bad `PeerAuth` signature is also
`auth_failed`. `auth_failed` stops dialing that target until the target is changed. The same node_uuid arriving
with a different boot id is a clone (N8), not a duplicate link.

**N7. Fork quarantine and re-issue.** Two validly signed different entries at one (origin, incarnation, counter)
prove the key holder forked its log. Every node holding both freezes that log at the last common counter, keeps
the conflicting entries in quarantine (`journal_forked`), stops pulling beyond the frozen counter and records fork
evidence. The owning node (when it holds no clone evidence, N8) starts a new incarnation and re-issues, in original
order and with the original public fact IDs, every fact past the frozen counter from all branches, re-signed under
its key. Idempotent apply makes re-issues no-ops where already applied, so every node ends with the union of facts
and never authors under the frozen incarnation again. These are the only defined repairs for forks; no node merges
branches by any other rule.

**N8. Clone gate.** One key live in two daemons is detected by the handshake (`node_collision`), a third node's boot
comparison, a lineage branch (two own genesis entries naming one predecessor) or an `own_unknown_newer` log. A node
holding clone evidence about itself takes no automatic identity action (no owner rotation, no restore rotation, no
re-issue); it keeps authoring locally and recording evidence. Clones are never healed automatically. The operator
repairs them (A5): move one copy's `<state_dir>/node/` directory aside so it starts as a new node, then run
`sync clone-cleared` on the keeper; a single copy that is a restore these rules cannot tell from a clone runs
`sync clone-cleared` alone. `sync clone-cleared` and the other mutating sync commands record
`operator:local-user:<uid>` provenance (A3).

**N9. Derived events are local.** Derived `info`/`warn` events (overdue, retirement and warning notices) are
decided and materialized on the node whose view caused them and are not replicated; only facts are. Settled
history never wakes anyone: catch-up of old facts applies under suppression (see Accepted limits).

**N10. Several Herdr servers on one node.** One daemon may serve several Herdr servers, and target ids are unique
only within one server (see C2). Four rules, enforced in the store by `seats::cooperative_claim` and
`seats::decide_continuity`:
- The caller claim's host locator names the Herdr server the caller's pane runs under. It is cooperative context
  like `target`: a hint the daemon checks, never attestation.
- The daemon accepts a claim only when the claimed seat is a local seat that currently sits on the attached
  server the claim names (A2, decided in the deciding transaction). The daemon attaches the named server on
  the request path, before any store call, when the caller is the elected owner's peer and the server's
  socket exists; a server that cannot be attached is `HostUnavailable` (retryable once it can be). A seat
  that is not local, or sits on another server, is CallerUnverified.
- A rebind under C1 or by an operator may move a local seat between Herdr servers of the same node, and never
  between nodes. `host_id` changes only in the same transaction that sets the new `target_id`, and the
  allocation decision records the server. C1 takes the server from the continuity command, not from a claim, and
  its candidates are local seats only.
- An unreachable or unattached server freezes wakes only for its own seats; seats on other servers keep waking.

**N11. Resync is an operator repair.** `sync resync --from <node>` rebuilds a damaged store from a peer and records
`operator:local-user:<uid>` provenance (A3) in its marker, `<state_dir>/node/resync.json`, and in the daemon log line
that starts the rebuild. The daemon stops, backs the old store up by `VACUUM INTO` and moves the old files aside
under `backups/<unix_ms>/` (`orig/` holds the moved bytes), and restarts on a fresh store under a new random
incarnation. Nothing is deleted: the operator removes the backups. The rebuilt store is pulled from `from` (a pin on
the rx source until a round with `from` completes, or ten minutes), and every verifiable entry of the backup is
read back through the one ingest path, so facts that never left the damaged node are recovered and corrupt rows are
never admitted. The rebuild loses node-local state that is not in the journal: bindings, `operations`, wake and
attention bookkeeping, `herdr_hosts` (rebuilt on attach) and service-managed threads (`journaled = 0`). The node's
own seats come back from their `seat.created` facts as unresolved seats until C1 continuity or an operator rebinds
them. It never merges seats and never moves one on heuristic evidence (N5).

**N12. Discovery hints come only from this user's processes.** The process-table scan behind discovered
`herdr_remote_process` dial targets reads only processes whose real uid is the daemon's; another local user's
processes are skipped before their argv is read, so they never become dial targets (ht-5fr.18).

**N13. Seat status is the home node's advisory word, never authority.** A node publishes its own local seats'
presence (`busy`/`idle`/`offline`), harness, last activity and workspace, tab and pane labels on `seat_status`
link frames (cap `seat.status.v1`); receivers relay them as given and keep the newest snapshot per origin. It is
link gossip, never a journal fact, and carries no provenance (it attributes nothing). A receiver keeps an entry
only for a seat it knows as remote with the snapshot's origin as its home node: a consistency guard (N4's author
rule), not caller verification. Remote presence and labels never feed wake, routing, deadlines, availability,
catch-up, seat resolution, attribution or retirement (C1, N5); a remote seat's availability stays `remote`.
Any display of it is only as fresh as the home node's status allows: unreachable home node means unreachable,
never a stale presence (`store::remote_seat_status::presence_of`, the one rule every reader uses). Peer node status (`node_info` version, stall flags,
positions) is diagnostic the same way: it changes no link, dial, seat or binding decision.

**N14. A remote address is resolved by its home node, as a read.** A seat argument `LOCATION@MACHINE` whose
machine is another node is sent to that node's daemon on `addr_resolve` (cap `addr.resolve.v1`) over the live
direct link (N6 binds the link to the node). That daemon resolves the location against its own live topology and
seat table (A2 on the node that owns the panes) and answers with at most one of its own resolved local seats; it
writes nothing, allocates nothing and attributes nothing, and the request carries no caller identity. The asking
node only learns a seat ID: it waits until that seat has replicated to it, and then decides the command exactly
as for that exact seat ID (A2, N3, N5). Cached remote labels (N13) never take part. A machine name is matched
against the node directory (uuid, uuid prefix, tag, host label); more than one match is refused, never guessed.
A node that cannot answer (no direct link, no cap, no answer in time, no live Herdr) leaves the address refused:
the CLI never resolves its location locally instead (`src/cli/seat_resolution.rs` `resolve_at`,
`src/service/remote_resolver.rs`). Remote session selectors (`b<tag><8>` whose tag belongs to another node, or
`b<tag><8>@MACHINE`) resolve the same read-only way via `AddrTarget::Session` -> `AddrOutcome::Session` over a direct
link that negotiated `addr.session.v1`, answering from the home node's `occupant_bindings` with seat, binding, harness,
role, optional label, and liveness without mutating state.

**N15. A peer-requested launch is this node's decision; a cross-node handoff is the sender's facts, or one signed request.**
- *A new terminal on a herdr-core* (`LaunchTarget::NewTerminal`, cap `peer.launch.terminal.v1`) is sent only to a peer that advertised the cap and is decided here like any peer launch: the terminal gets no parent and no caller (`internal peer-target-create`, alias `peer-tab-create`), and no seat arrives from the request. This node's launcher allocates the seat, for a new terminal and for a new tab on a herdr-core alike, after the terminal exists and before its gate opens: an ordinary guarded resolution of that terminal with no caller, then a `managed_launch` binding on the gate shim's process, the same process the harness becomes. The launch stays attributed to the peer node in its `peer_requests` row (`peer_request:<node_uuid>`); the binding's provenance is `managed_launch`, as for a Herdr peer launch (a binding carrying the peer provenance would fall out of every `managed_launch` check, such as the first check-in's replacement of the placeholder). The requesting seat is not used, no bootstrap record exists here and for a bare launch nothing is sent here and the gate reads a gate-only record on the `peer_requests` row (see the launch gate paragraph in H3); a handoff's gate opens on its staged Send (*Remote handoff*).
- *Handoff into an existing remote seat* adds no remote action. The thread, invitation, task message and ACK
  request are facts authored by the sender's home node for the sender's seat (A2 there, N3, N4), addressed to a
  seat the sender's node holds as remote (N5); the recipient's home node delivers and wakes them under the
  unchanged delivery contract. Before authoring, the sender's CLI asks the recipient's home node, on
  `addr_resolve`, whether the seat is eligible (resolved, nonretired, unheld, target present); that answer is
  advisory link data, read only, and an ineligible answer refuses the handoff. When the home node cannot
  answer (asleep, unlinked, no cap), a handoff to an exact seat ID (or `SEAT_ID@M`) that this node holds as
  a remote, nonretired seat is authored anyway, like a send that queues until the node returns, and the CLI
  says the check used replicated state only; a path address (`SPACE/TAB/PANE@M`) still needs the home node
  live (N14).
- *Remote launch* (`handoff --new-tab --space SPACE@M`, `handoff --pane P@M`, `launch --pane P@M`) is the one
  action a node takes on another node's request. The request (`launch_request`, cap `peer.launch.v1`) carries
  only a frozen plan (target, a harness id registered here, argv, and for a new tab an absolute `cwd` on this node) and the
  requesting seat as a claim. This node decides it against its own canonical view: its daemon checks the target
  pane or workspace exists, and then runs this node's own `launch` for it as a child process, so the launch is
  exactly a local `launch`: an available shell pane, the pane's seat through ordinary guarded resolution (a
  held target refuses, C2), a registered harness here, the `cwd` existing here, and the `ObservedStartup`
  guard before `managed_launch` (A3). A new tab is created first in the named workspace with a label that ends
  in `[from <tag>]`, the requesting node's tag. It never verifies the requesting seat (cooperative, A1, same user), and it never acts as
  that seat: the launch is attributed to the peer node (`peer_request:<node_uuid>`), the new seat is a local
  seat of this node, and its binding is `managed_launch` until its own agent checks in. A request names only
  a launch; besides a handoff's three facts below it cannot send, ACK, invite, join, repair, rebind or retire
  anything here.
- *Remote handoff* (`handoff --pane P@M`, `--new-tab --space S@M`, `--new-terminal --space @M`, cap
  `peer.handoff.v1`): the request may also carry a profile directory on this node (for a new tab or terminal; a pane request carrying one is refused, as a guarded local pane cannot change its profile directory), the sender's summary and the
  task message signed by the sender's node (a sender block). This node checks the block against the link's node
  and the sender seat's replicated home before anything else; any failed check refuses and writes nothing (a
  sender node key or sender seat not replicated here yet answers "unavailable", unrecorded, and the requester
  asks again). It then allocates the seat, writes the pair's `thread.direct` (when the pair has none), the
  recipient's join and the signed `message.sent` in one transaction, and only then launches (Herdr) or opens
  the gate on that staged Send (hc), so a launched agent always has its task. The request still cannot ACK,
  invite, settle, retire or act as the sender seat in any other way.
- The request's id is derived by the requester from its frozen intent, so a retry after a link drop, a crash
  or a restart repeats the same id; this node records each id and its progress (received, tab created with its
  pane, launched with its seat) in `peer_requests` before each step and answers a repeat with the recorded
  outcome, never a second launch. A request still running when this node's daemon restarts, or whose child
  exits without an outcome, is recorded failed (`interrupted`, naming any tab it created); it is never resumed
  or relaunched automatically (on Linux its child ends with the daemon; on macOS an orphaned child can still
  finish the launch after the row reads failed, an accepted limit), and this node's operator (`operator:local-user:<uid>`) is the only one who
  decides what happens to a tab it left. Rows are kept 7 days.
- Every peer-requested launch is visible here: one `daemon.log` line per request and outcome naming the
  requesting node and the request id, and `peer list` shows each node's peer-requested launches.
- A peer without `peer.launch.v1` gets no frame, and the requester refuses with that reason; nothing is ever
  launched through the requester's own Herdr instead. A handoff to a peer without `peer.handoff.v1` is refused with
  an upgrade error; there is no two-step fallback.
- *Target-side `--model` alias resolution* (`LaunchPlan.model`, cap `peer.launch.model.v1`): when an adapter's
  `prepare_remote_model` defers a `--model` family alias (such as `agy`'s `neon` or `neon:xhigh`), the caller
  validates alias syntax locally and carries the deferred alias in `LaunchPlan.model` only to a peer that advertised
  `peer.launch.model.v1` (and a local daemon advertising `peer.launch_model_v1`). The receiving node's `decide`
  resolves the alias against its own harness catalog (degrading to pass-through when unreadable), freezes the resolved
  model ID into `peer_requests.plan` (`argv` updated, `model: None`) before any tab/terminal creation or handoff
  staging, and records any target-side refusal (such as an unknown explicit effort or duplicate `--model`) so retries
  replay the recorded outcome. Full model IDs and adapters without deferred alias catalogs fold on the caller with
  `model: None` and do not require `peer.launch.model.v1`.
- *Read-only remote model catalog queries* (`models --kind HARNESS --space @MACHINE` / `--on MACHINE`, cap
  `peer.models.v1`): sent on `models_query` / `models_reply` only over an authenticated direct link (`N6`) that
  negotiated `peer.models.v1` (and a local daemon advertising `peer.models_v1`); peers without the capability receive
  no frame and the query refuses with no side effects or local fallback. The destination node runs read-only catalog
  discovery against its own `PATH` (`--harness-binary` is refused for remote queries) and an optional validated
  absolute existing `--profile-dir` there, under per-link concurrency (`MAX_INBOUND_IN_FLIGHT = 4`) and a 15 s probe
  budget, writing no seat, binding, journal fact or `peer_requests` row and carrying no caller identity. Replies are
  unsigned advisory link data bounded per field and truncated to the link's `max_frame` with an omission note; remote
  launches and handoffs still decide preflight against the destination node's own catalog in `decide`.

**N16. Forgetting a dead node is a local view repair.** `peer prune` (an operator command; a dry run unless
`--yes`, recorded `operator:local-user:<uid>` per A3 in `sync_forgotten_nodes` and one `daemon.log` line per node)
forgets the nodes of one host label that are provably dead and unreferenced. The host label is a required scope
filter, never proof of identity: no replicated evidence ties two keys to one machine (N1), and none is inferred. A
node is forgotten only when, in one transaction against this node's canonical view (A2):
- it is not this node, has no live link and no enabled dial target that learned it;
- no contact (direct or relayed; with none, its first sight) within `--older-than-days` (default 7);
- no fork or open clone evidence names it (N7, N8: that evidence stays visible) and no `peer_requests` row does;
- every node of its island passes the same checks, where two nodes share an island when a journal entry of one
  needs an entity (`journal.needs`) an entry of the other creates (`journal.creates`). Facts are the only
  replicated references and the journal is never compacted, so a node a kept node references, or that references
  a kept node, is kept (`referenced_by`). A log holding entries of an unknown layout (`parked_layout`, whose
  references cannot be read) keeps every candidate unless it is itself prunable.

Forgetting deletes nothing and is not replicated. Its rows, logs, seats and threads stay as they are (N5: a remote
seat is retired only by its home node). This node leaves the forgotten nodes out of `peer list`, `sync status`,
`sync unapplied` and `@MACHINE` matching (N14), and its coordinator neither wants nor advertises their logs: a
receiver-side pull policy with no frame change, so a peer that still holds the logs keeps them, and a peer's
explicit `want` for a log this node holds is still served. Every node decides for itself: the same command on each
node forgets the same islands, because the island rule reads replicated data only (the contact times are each
node's own). `peer prune --list` shows the tombstones.

A tombstone is removed, and the node is shown and its logs wanted again, in exactly two ways, each recorded:
- the operator undoes it: `peer unforget NODE` (a dry run unless `--yes`, `operator:local-user:<uid>`, one
  `daemon.log` line);
- the node itself completes a direct link handshake with this node (N6 binds the link to its key), which proves it
  alive: the daemon removes the tombstone in the same write as an `unforgotten` `peer events` row and logs it.
  Relayed contact, gossip or a third node's link never removes one.

## Pi native extension (2026-11-14, ht-jr1g; amended 2026-12-28, ht-aulh)

Pi admits an explicitly claimed terminal TUI owner (`HERDR_THREADS_PI_ROLE=top_level`,
`HERDR_THREADS_PI_MODE=tui`) or an explicitly claimed child session (`HERDR_THREADS_PI_ROLE=child`
across `HERDR_THREADS_PI_MODE=tui|print|json|rpc`). Its extension supplies the native
`sessionManager.getSessionId()` together with `HERDR_THREADS_PI_SESSION`, role, mode and its
positive process PID in `HERDR_THREADS_PI_PID` (marking the session `child` when an inherited
`HERDR_THREADS_PI_ROLE=child` or foreign `HERDR_THREADS_PI_PID` is present, when `ctx.mode` is
`print|json|rpc`, or when daemon `SessionStart` classifies the caller as a subagent under
`HERDR_THREADS_CHILD=1` or A4 Rules 1–3). The client selects the innermost actual supported pi
entrypoint or native process before checking those claims. A PID variable alone never identifies
pi. The claimed PID must equal that selected process; an inherited outer PID on the current claim,
missing or malformed role/session/mode, or `top_level` with a non-`tui` mode refuses attribution.
Hook payload fields must agree with
that same environment and actual process fingerprint before any lifecycle, Current or SessionEnd
binding event. Evidence failure returns a decode refusal; it never downgrades and proceeds with a
SessionEnd event. These are cooperative consistency checks under `cooperative_env_session`, not
security or native top-level attestation. `PI_SESSION_ID` alone grants no attribution.

Startup/reload, new, resume and fork claim their native session through the existing lifecycle
rules; compact/tree re-entry retains it. Native metadata never merges seats or moves/ends a
binding by inference. Shutdown reports only the existing SessionEnd liveness disconnect. Local
execution and branch fences invalidate stale callbacks, retries, timers and pending context
evidence; cleanup removes only environment values still equal to the old owner's. A failed
best-effort disconnect retains the existing conservative stale-liveness limit.

Pi's lifecycle hook is observer-only: it registers/refreshes the canonical binding and carries
fixed guidance/routing/diagnostics, never inbox or notice bodies. The adapter's neutral
channel-owned output policy omits canonical CheckIn inbox hydration and notice selection before
settlement; it advances neither warning-offer nor notice-offer frontiers for omitted output.
Hook stdout grants no hook-context receipt, display, lazy completion or read-cursor advancement
(`subagent_hook_stdout_acks = false`: Pi children open no `watch` channel, emit no `TurnEnd` idle
edges, inject `TurnStart` hook output as `custom_message` with zero `TurnStart` stdout auto-ACK, and
settle their own `Session(self)` receipts only via explicit `ack` or text `inbox`).
Existing lifecycle cursor seeding and reconnect history rules retain their ordinary semantics.
For top-level TUI owners, only the extension's watch channel delivers mail. Guidance is tracked separately and never ACKed.

Under the existing `cooperative_mod_delivery` provenance, a pi receipt requires the exact full
unchanged custom-message frame and nonce both in the current native session's finalized current
branch and in its model-bound context callback, under the same admitted local execution and branch
revision. The extension then names only eligible complete ordinary/lazy IDs with
`watch ack --via context`; it invents no stored-row ID. Returned drafts, preview entries, void API
returns, queue acceptance, message-end events, context without the accepted current-branch entry,
and accepted entries without later context supply no receipt. Truncated items never ACK and
invitations are never automatically accepted. Failed ACKs retry only already evidenced exact IDs
under their original execution/branch fences. Tree changes invalidate unconsumed evidence;
previously valid receipts remain settled.

Wake uses the existing guarded native host lane and content-free marker, never the extension's
sendMessage API. PushChannel delivers bodies and IdleWake::Native keeps that channel from
suppressing native wake. Threshold admission, process/seat/host fences, idle rechecks, submitted-wake
receipt accounting and the focused-pane minute of observed emptiness retain their existing rules.
The pi-local parser requires the observed default editor's full-width rule pair, one blank row,
expected cwd/stats footer and styled reverse-video cursor at column zero. Visible drafts,
multiline/wrapped input, text/tool Working headers, built-in model/settings selectors, inline
extension prompts and unknown layouts refuse typing. No stash, editor takeover or key tracking.
The named/tmux host additionally requires its verified binding and explicit turn edges: TurnStart
reports Busy, and Observer-only TurnEnd reports Idle only with source=settled from actual
agent_settled or source=startup after successful admission, each carrying idle:true from a fresh
current-owner native check. Queued calls are serialized and owner-fenced before execution; missing,
false, malformed or stale idle evidence never authorizes an Idle report. No hook mail or receipt
authority is added. A host without composer wake (today hc and unverified named seats) reports
no_wake even if its channel delivers during a user-driven run. Missing channel delivery falls
back to explicit inbox; reconnect retains bounded backoff. Omitted/displaced bodies remain
canonical and unacknowledged for replay.

Accepted native-screen limits (explicit coordinator decisions after real-TUI captures): another
extension's focus-capturing custom overlay can preserve the same empty composer/footer and idle
host metadata, so it can intercept native wake. This integration opens no overlays. Public UI
spans are queued asynchronously before handlers run and cannot guarantee a pre-open veto; a hook
Busy report is not a native Herdr guard. A spaces-only draft whose cursor has been moved back to
column zero is byte-identical to empty even in styled output; native wake can type into/submit it.
Spaces with the cursor elsewhere are refused by the styled read. These equivalences are recorded
as limits, never claimed as passing draft preservation. The existing focused-pane observation
window mitigates interaction but proves no internal UI focus or buffer content. No readiness widget
or private runtime field is used. Unknown or missing styled observations still fail closed.

A separate accepted limit is text another extension sets with `ctx.ui.setEditorText` that Pi has
not rendered. The editor API can report a nonempty buffer while both plain and styled terminal
captures show an empty composer; native wake can append to and submit that hidden text. This
integration never sets editor text. Ordinary terminal typing renders the user's draft and remains
subject to the visible-draft refusal above. The native fixture must verify a genuinely typed draft
after its source command, not substitute internal editor state for rendered evidence. Follow-up
`ht-1z1n` covers a supported readiness witness for these screen limits. This finding changes no
shared native gate or other harness policy.

Accepted limits: the explicit role is the bundled extension's cooperative assertion. A third-party
launcher that strips ownership/child markers and starts another interactive TUI on an unoccupied
named seat is indistinguishable from a new ordinary owner and must participate in the child
contract (`HERDR_THREADS_CHILD=1` or `HERDR_THREADS_PI_ROLE=child`; occupied panes and outer/non-interactive
pane launches are still demoted by daemon A2 Rules 1–3). Arbitrary SDK/multisession and
unknown-child hosts without the extension or child markers are excluded. Custom or remote shells that strip owner claims
cannot be attributed. Current-branch and context observation are not disk flush, provider receipt
or model consumption: later context handlers can transform/remove data and downstream transport can
fail. Late callbacks that escaped an extension/runtime's own fences cannot supply native
attestation; local evidence is only the cooperative claim carried by that invocation. An upstream
layout change beyond the captured default grammar refuses native wake until qualified. No new
provenance, wire field, seat merge or heuristic continuity rule is
introduced.

## Accepted limits

- Process continuity across the kernel boot upgrade (ht-ma6i.44). A binding whose fingerprint was recorded before the
  daemon recorded kernel boot ids has none, so process continuity decides nothing for it until its session's next claim
  restamps it; that session's own check-in reattaches it cooperatively.
- Continuity key conflict cap (ht-ma6i.2). The conflict table holds 256 rows. Past that a conflict claim is still
  refused and the daemon logs it, but nothing is recorded, so that pane has no hold against keyless resolution and no
  alert. Accepted because 256 concurrent conflicts is pathological.
- First-turn hooks and the continuity key (ht-ma6i.2). A harness whose hook does not fire until its first turn (the
  Codex TUI) presents no key while idle, so it reattaches on its first turn. A launcher that needs the seat at once
  starts it with a prompt.
- A service that never acts (ht-ma6i.3). A keyed seat reversibly retired or unretired stays that way until its service
  acts or an operator retires it: threads runs no timer for a keyed row, so obligations it owes stay frozen or pending.
  The owning service owns the undo window; `herdr-threads human seat retire --operator` always finalizes. A keyless row
  is timed (ht-eu3v) and finalizes on its own.
- A keyless seat's close is un-retired only through a resurrect (ht-ma6i.3, amended ht-eu3v). `UnretireSeat` stays the
  key owner's; a keyless seat comes back through `seat rebind --operator` or `ResurrectSeat`, which also place it.
- A frozen seat misses ACK warnings (ht-ma6i.3). ACK-request warnings reach their departed origin through SQL triggers
  that skip a retired seat, so an origin frozen when one fires gets no row, and sees the state in `pending-receipts` on
  reattach. Rewriting the triggers for one informational warning is not worth it; invitation warnings and materialized
  warning jobs (`warning_unit` / `is_warning_recipient`) do reach it.
- A store restored from its own log (ht-ma6i.3, ht-ma6i.7). Keys are local and facts do not carry them, so a seat
  restored reversible keeps its row and reads retired with no key row: `UnretireSeat` answers `Unauthorized`. The row is
  timed (ht-eu3v), so it expires and finalizes on the keyless clocks, any service session or the operator can finalize
  it at once, and the operator or a v4 session can resurrect it.
- Seat resurrect (ht-eu3v). (1) Senders learn that a closed keyless recipient's obligations settled up to 24 h later
  than before; sends to it are still refused as retired at once. (2) A thread whose remaining members are all
  reversibly retired archives only after they finalize (7 d), because a reversible seat stays a live member for
  archival. (3) Service-required invitations and requirement episodes of a closed keyless seat stay pending until it
  finalizes; their service owns them. (4) A node that does not know `seat.obligations_expired` keeps those
  obligations pending until it upgrades and replays the parked fact, or the seat finalizes; an obligation created
  within clock skew of the expiry can land on either side, judged against the origin's clock. (5) Expiry and
  finalization run on the home daemon's deadline lane, so a daemon down past a clock acts on its first pass after
  start; and a keyless seat's service authority is any service session (cooperative, same-user). (6) A store restored
  from its own log whose later entries (a `seat.unretired`, ACKs after a resurrect) stay unreachable for more than a
  full window after the replay expires and then finalizes a seat that is live elsewhere in the history: replayed rows
  wait 24 h and 7 d from the replay, not from the cutover, which bounds this to a peer down that long after a restore.
- Service restore of a held seat (ht-0f0r). Herdr target ids prove nothing across a new incarnation (C2), and threads
  does not prove that Herdr kept a pane's id across a cold restart. herdr-graph observes that it does; if Herdr gave the
  saved id to another pane, a service's restore seats the old seat on that pane. The evidence is the service's explicit
  call, never an inference by threads. This is the limit the operator's `seat rebind` of an unresolved seat already
  carries, now reachable by a v4 session, the same class `ResurrectSeat` brought in (ht-eu3v). The structural
  continuity paths do not carry it.
- A node that does not know the reversible kinds (ht-ma6i.7). A pre-3.1 node parks `seat.retired_reversible` and
  `seat.unretired`, shows the seat live until `seat.retired` arrives and keeps its overdue running; a message it sends
  meanwhile reaches the home node as an ordinary fact whose receipt stays frozen with the rest. After the upgrade it
  replays the parked facts in order and lands in the state of a node that knew them, except that a deadline it held
  through an episode a `seat.retired` then ended was never shifted; that obligation has settled. A replayed
  `seat.unretired` shifts only obligations created by its `unretired_at`, judged against the origin's clock, so one
  created within clock skew of the un-retire can land on either side. A signed hash-chained
  log cannot be filtered per link, so the fact registry is the capability gate.
- Hookless harnesses and the continuity key (ht-ma6i.6). A plain CLI resolve presents the key for the caller's own pane
  (never `launch` or a recipient resolving another pane), so a key bound elsewhere mints no seat there. It carries no
  native session or liveness, so it cannot claim a reattachment: a hookless harness (plain-CLI Codex) does not reattach by
  key, and its pane stays unresolved until a hooked agent or the operator acts.
- Two episodes in one millisecond (ht-ma6i.22). A reversible episode is named by its seat and `retired_at`, so a second
  episode of the same seat whose retirement lands in the same millisecond as the first reads as a copy of it
  (`episode_effect_recorded`) and its `seat.retired_reversible`, `seat.unretired` or `seat.retired` changes nothing on a
  node where the first took effect. A retirement, un-retire and second retirement within one millisecond is not a real
  sequence.
- Hermes gateway and the continuity key (ht-ma6i.23). Observed on Hermes 0.22.1 and later: the gateway's client
  environment filter refuses any variable name containing `KEY`, even when listed in
  `terminal.client_env_passthrough`, so `HERDR_THREADS_CONTINUITY_KEY` never reaches a gateway session's hook. A keyed
  Hermes clone behaves as a keyless one: a restored pane gets a new seat or stays seatless. The agreed variable name
  stays, because herdr-graph launches no Hermes.
- Key inheritance outside threads (ht-ma6i.6). threads' own `launch` and `handoff` start nothing with the key: Herdr
  `agent.start` carries argv only, and the launch-gate shim, the detached daemon and a peer launch child drop it. A
  process an agent starts in another pane with its own environment presents the key there. While the key's seat is
  live it gets a `key_live_elsewhere` conflict: the key's seat is unharmed and the pane stays seatless, its hook quiet,
  whatever key it presents next. While the key's seat is unresolved (after a Herdr restart, before its own session
  claims it) and that pane has no resolved owner, the claim reattaches the key's seat in that pane (the key is the
  evidence, `cooperative_continuity_key`); the seat's own session then finds its seat placed elsewhere and an operator
  `seat rebind` moves it back. Unsetting the variable does not lift the hold. The exits are an operator `seat rebind` or `seat
  resolve --new-seat` on the pane, the pane's close (a coherent publication no longer shows it), the key's release, or
  a C1 claim that rebinds an unresolved seat there.
- Service-asserted key binding (ht-ma6i). A service that names the wrong seat in `ReserveContinuityKey` makes that
  seat reversible and reattachable by the key. Accepted because the model is cooperative and the service is the
  same user; `bound_by` `service_reservation` records that the agent did not present the key itself.
- Live-holder and child-harness attribution (Option C, ht-2x2x). Occupancy and outer-harness checks
  read canonical bindings and the daemon's live process table (cooperative same-user consistency, not
  adversarial verification). Accepted limits:
  - **Hermes gateway carve-out (`process_spans_seats`).** A Hermes gateway PID serves many panes and
    stays alive after one pane's client exits without `on_session_finalize`, so on unnamed panes
    Rule 1 skips unrelated successors beside a `process_spans_seats` holder while still classifying
    direct descendants (`caller_ancestors.contains(&holder.pid)`) as read-only children on both
    unnamed panes and named seats (and keeping named-seat M7 intact). A child launched inside a
    Hermes pane is caught by Rule 1 (descendant), Rule 2 (outer `hermes` in `/proc`), or Rule 3
    (non-interactive argv); an interactive child that detached via `setsid` (`ppid == 1`) on an
    unnamed Hermes-held pane, or a second session inside the same gateway PID arriving with
    `platform = "cli"` and empty `parent_session_id`, cannot be distinguished from a normal
    sequential switch.
  - **Runtime-disabled plugin/extension modes.** `pi --no-extensions` (without `-e`) and
    `opencode --pure` / `OPENCODE_PURE=1` do not load the extension or plugin at all, so they have
    no runtime hook entry point for automatic in-turn child delivery; CLI calls from those processes
    still obey daemon A2 Rules 1–4 (`top_level_required` on governance writes and the scoped subagent allowlist).
  - **Custom launcher wrappers.** Rule 2's env-free `/proc` classification matches each adapter's
    `CallerEnvShape` (`process_names` / `process_match`); an outer harness invoked through an
    unrecognized custom wrapper (for example `opencode` via a custom `node`/`bun` wrapper outside
    its `opencode` basename) is not recognized in `/proc` if the pane is otherwise unoccupied.
  - **Plain shell scripts without a child harness.** A shell script or command run inside the
    top-level agent's tool shell that invokes `herdr-threads` directly (without spawning a child
    harness process) shares the top-level harness's PID and session environment and remains
    attributed to the top-level session.
  - **Named-seat families.** Two unrelated sessions sharing a named seat through a common ancestor
    where the caller is an ancestor of the holder remain admitted; descendants of a live named-seat
    holder are classified as read-only children, and unrelated live processes are refused M7.
  - **Same-user process forgery.** A same-user process that fakes a fingerprint or starts after a
    holder's liveness row disconnected is admitted. It prevents accidental hijacking and duplicate
    ACK/top-level obligations, not an adversary (D19, ht-2x2x).
- Typo seats (named seats). A seat-acting call under a name allocates the live seat of that name when none
  exists (`seats.name` on the built-in named host, the CLI prints M8 `herdr-threads: created seat <seat>
  (<name>)` once), so a misspelled name is a new seat, not an error. Reads (`inbox`, `seat list`,
  `thread show`) never allocate: an unknown name yields nothing. The daemon decides by the canonical view
  (A2); the name is a cooperative same-user claim, not evidence. An unused typo seat is retired by the
  operator.

- Remote seat names (N7). A named seat's name travels as `seat.created.display_name`; a receiver keeps it
  as `seats.name` of the remote row only when it parses as a `SeatName`, else NULL (never a rejection). It
  is display and the `name@node` selector, a cooperative claim of the seat's home node: two seats of one
  name on a node make `name@node` a refused conflict, never a pick, and no name feeds routing, wake or
  attribution. Names never change after publication.

- Named-seat restore (D12, SA4, N3-restore). An own `seat.created` with a `display_name` pulled back after a wipe
  restores unresolved on the named host at target = name. When a non-retired local seat of that name already
  exists there, resolved or unresolved (the rows `seats_live_name` covers), the restored row is inserted with
  `name` NULL, the held marker; its held name is the `display_name` of its own `seat.created` fact (nothing new
  is stored, no `allocation_decisions` kind). Limit: there is no merge and no automatic pick. A resolve of the
  name keeps reaching the existing seat and named continuity never reattaches the held row. The held row gets
  the name only in the retire transaction of the existing seat (`human seat retire SEAT --operator` or
  `seat retire --self`), which hands it to the oldest held row of that name (by `created_at`, then id); named
  continuity then reattaches it on the next resolve. Retiring the held row leaves the existing seat alone.
  `seat inspect` shows the held name as `hold: reason_data held_name:<name>` and `doctor` lists each held seat
  with the seat that owns the name. Two live candidates never trade a name.

- Read-only bindings (D3, SA7). A caller whose environment carries `HERDR_THREADS_SEAT_READONLY=1` has its
  binding recorded `occupant_bindings.readonly = 1` by its check-in (the flag only rises; the CLI sends it,
  the daemon decides). A read-only binding reads, advances its own cursors and sends like any other, but a
  display-like settlement (inbox display ACK, mod or hook delivery confirmation) made under it settles
  nothing, and no pull of its offers a receipt-bearing row, whether a hook pull, a mod channel's presentation
  pull or the watch fallback's page: they stay pending for a writable binding, and an explicit `ack` is
  unchanged. Seat-addressed handoff alerts (`handoff_obligations`, N5) follow the same limit: a read-only
  pull omits their `lw1:` warning-offer controls, and when a seat's reachable top-level wake targets
  (connected non-human top-level bindings, or its dormant binding when none are connected) are all read-only,
  seat-addressed alerts neither target read-only bindings nor natively wake the seat (they wait until a
  writable target exists). Its mod channel is never judged stalled and does not suppress the seat's wake, since it cannot
  discharge the row (a seat whose only channels are read-only has no channel wake, and a read-only
  channel does not keep a stalled writable sibling from falling back to the native wake).
  ACK obligations belong to the role and the first writable display discharges them, so a headless
  `claude -p` or `codex exec` session that must not discharge them sets the variable. The marker is a
  cooperative same-user claim like the rest of the caller context; a plain seat-acting call (and the mod's
  `watch`) under the variable first sends that check-in, so every enrollment path records it, and a
  refused check-in refuses the call (a readonly caller never falls back to writable); a session that omits
  the variable is writable. A subagent, a person and a retry replay send no such check-in. A
  readonly caller's inbox display records and submits no ACK settlement (the daemon would skip it) and
  exits 0. Accepted limit: a plain-only named seat's first call under the variable is refused until the
  named host has observed the seat; the refused check-in stays a pending local intent, recovered with
  `retry <ref>` (or by enrolling the seat through a hook first), because falling back to writable would
  void the marker.

For the generic join frontier (excluding active direct-invitation acceptance above), pre-join lazy
mail is seat-level, not per binding (A8). A seat-pending row is settled for the
seat by the first top-level binding that displays it; a sibling top-level binding gets no copy, and a subagent
never sees it. A join raises every open binding's cursor to the head, so on a rejoin an older sibling skips
joined-era mail another binding of the seat read or passed. A lazy row at or below the seat's furthest cursor
is never marked, even when that cursor came from a fast-forward, an ended binding or a subagent's
`AdvanceCursors` rather than a display, so such a row undisplayed by any binding is passed by all of them after
the join. This keeps a mixed opening (lazy and ordinary rows
interleaved) from re-offering ordinary rows already offered or ACKed as pending receipts, which one per-binding
cursor cannot express. A human seat's pre-join ordinary messages get no pending-receipt path (unchanged).
The narrow active direct-invitation acceptance exception preserves independent own streams, as
described above; its mixed-mode read behavior differs from this generic join frontier.
The text accept's thread-scoped display (A8, ht-br0) is pinned by `tests/hook_entrypoint.rs`
`codex_pair_accept_output_carries_the_opening_message`,
`text_pair_accept_shows_each_lazy_opening_row_once_across_accept_and_hooks`,
`text_pair_accept_with_more_than_a_page_prints_one_working_inbox_next_line`,
`text_pair_accept_completes_the_opener_for_the_accepting_binding_only`,
`text_generic_accept_shows_seat_pending_lazy_mail_once` and
`human_json_and_machine_accept_leave_the_opening_message_pending`, the mod tests
`text_accept_with_a_live_mod_channel_prints_nothing_when_the_channel_completes_in_time` and
`text_accept_with_a_live_mod_channel_shows_the_opener_after_the_grace`, the store tests
`thread_scoped_page_lists_only_that_threads_lazy_rows` and
`thread_scoped_page_stops_at_the_first_unread_ordinary_row`, and the CLI unit tests in
`tests/cli/accept_delivery.rs`.

Delivery-only cleanup recovery retains a private, bounded versioned terminal record after
intent/progress removal. It preserves exact original immutable intent bytes and the genuine
completed fence result and staged-work report; it records no new provenance. This local
record never authorizes live work or proves canonical completion: every replay must classify
the original actor, compare the canonical namespace and obtain the exact canonical Completed
fence before presentation or cleanup. It permits honest replay after output, unlink or directory
sync failure, at the cost of retained local disk records. It is not live archival protection;
malformed or contradictory records conservatively refuse, and canonical terminal state dominates
stale archival scans. Public new modes require the guarded runtime capability. Delivery
carries the exact frozen Agent original and namespace on restricted phase and read
requests; the daemon compares its independently selected path bytes before preparation,
effects, replay and historical presentation. Read-only preparation checks the canonical
caller, channel and recipient before local publication. Each live effect checks current
recipient eligibility in its deciding transaction. A resolved unbound recipient is allowed;
this neither starts an agent nor accepts an invitation or ACKs a receipt. Completed
presentation checks the exact canonical fence and retained report without live mapping
requirements. Generic runtimes without the required producer/deciding adapter do not
advertise this capability and cannot execute these routes.
Linked bootstrap Invite and Send phases derive their required namespace and exact
payload from canonical child-key registration, full frozen parent and attachment.
Missing selected context refuses even cached history; unregistered legacy phases
retain their existing behavior. Completed linked history skips only live guards.

A retained successful version-1 bootstrap launch report is
validated against frozen V1 composition: the original generated prompt bytes and the
original Codex/Claude acceptance grammar with empty owned argv, never today's renderer
or registry. Deciding completion, completed preview, terminal decode and presentation
share it. Validation does not repeat the producer's filesystem routing lookup: it
accepts only the verbatim canonical-namespace routing object (valid instance UUID) or
the null-routing form, with identical fallback and suffix; any other routing refuses.
So if a symlink component appears in a not-yet-existing namespace suffix, or the host
endpoint parent changes, between preparation and launch, the launch-time canonical
object differs and that genuine report refuses, without relaunch or data loss.
Fresh Root preparation and launch still apply today's native admission and geometry,
and refuse before effects when today's composer would differ from frozen V1, so a
future composer change stops new Root launches rather than producing reports that
completion cannot validate.

Canonical automatic handoff storage retains the full normalized V2 original request,
including frozen scope, caller, digest, namespace, child keys and any outer launch,
context and startup template, within 128 KiB for historical absent-policy originals
and 512 KiB for modern explicitly frozen invitation policy originals. JSON escaping counts;
a syntactically valid plan can exceed this representation ceiling. Shared request
validation refuses it before local publication or canonical effects; no fields are
truncated or omitted to make it fit. Exact historical presentation compares this
complete immutable original and canonical attachment. This bound creates no new
provenance, receipt authority or permission from local data.

The additive V2 automatic topology parent retains the full original agent claim,
scope, namespace, topology, launch, startup template and delivery payload within
128 KiB for historical absent-policy originals or 512 KiB for modern policy
originals. Its exact typed attachment is derived from that original and canonical
creation and ordinary resolution; the corresponding original's capacity applies. V2 has no Invite
phase or wire key. A registered child cannot fall back to unlinked admission.
Possible-start checks require fresh sealed canonical creation evidence, original
claim, exact recipient owner and current pair lifecycle; Send success grants no
start authority. Exact child-completed/parent-incomplete reconciliation retains
only the original successful report and absorbing tombstones, even after binding
or membership changes. It cannot create another message or launch.

V2 recovery uses the authenticated local-account operator lane and an immutable
inspection digest. Its request and complete retained historical result each fit
256 KiB for historical absent-policy originals. Modern recovery retains at most
2 MiB of encoded JSON; escaping and nested copies count. General requests remain
limited to a framed 1 MiB, including modern recovery requests. Fresh overflow refuses
atomically. At most one creation/noncreation decision and one subsequent
cancellation are retained per attempt. Recovery never replaces the original agent
claim, allocates a seat, proves quiescence or authorizes native submission. An
unknown attempt cannot become transport-proven not-submitted; an inspected
noncreation decision starts a distinct attempt while retaining the unknown record.
Modern automatic public admission checks the aggregate future envelope before local
publication and the canonical first Begin repeats that check before inserting a
parent. It derives supported generated startup prompts, frozen template/native argv,
128-byte escaped opaque identifiers, bounded creation/witness fields, the 4096-byte
operator reason and every request/result/reservation/recovery/local envelope. Independent
metadata maxima may therefore be refused even when the body itself is within 65,536
UTF-8 bytes. No retained identity, body or history is clipped. The framed response
exception is exactly 2 MiB only for a known AutomaticBootstrap request with a frozen
modern policy (Some) and its matching result family. Historical absent-policy (None)
requests retain their preexisting 1 MiB response ceiling, as do every other request,
response, watch, service and error. The historical 256 KiB canonical recovery-result
limit is separate: transport does not add a semantic validator for handcrafted
historical results between 256 KiB and 1 MiB.
The client chooses its allocation limit from the known request before reading the
frame body and checks result family plus request/instance/boot and embedded original
identity correlation.

A modern successful automatic launch canonically retains the explicitly versioned
`automatic_launch_summary_v1`: truthful started outcome, exact pane/seat/harness and
composed argv, and a separately named `full_report_digest`. Optional generated
diagnostics are omitted from this summary. Their exact generated JSON bytes are
streamed to a private deterministic local artifact after bounded critical started
progress is synced; the full-report digest hashes those exact bytes, independently
of the canonical summary digest. The artifact's path, presence marker and hash are
cooperative local hints, never authority. Critical retry, recovery and completion
never decode the artifact. A missing, unreadable or unsuccessfully written artifact
cannot authorize another native submission or invalidate canonical Completed replay.
A non-Started report uses a distinct bounded local noncompletion observation and
never becomes a successful canonical completion. Any possible native start keeps the
existing no-relaunch guard, including IO failure or interruption before summary sync.
A valid frozen modern original and exact canonical Completed result remain readable
when child progress and the optional artifact are truly absent. If no real retained
message ID is available, presentation uses a null message and an explicit unavailable
marker. It performs no Begin, Ensure, Send, launch or new-capability admission to
reconstruct one. Existing corrupt or mismatched child records still refuse.
Historical absent-policy reports, bytes, digests and presentation remain unchanged.
The generated summary contract covers supported public producers; it is not a
promise to carry arbitrary externally authored diagnostic JSON through a request.

Live automatic parents protect archival before child registration and on the exact
selected thread. Completed or cancelled tombstones release only that parent veto;
replay cannot restore it or cancel a live downstream child fence or journal hint.

Canonical topology storage has encoded-byte ceilings for retained bootstrap envelopes:
512 KiB for the full frozen identity; 128 KiB for metadata-only creation evidence
and attachment; 1 MiB for an immutable recovery decision; and 2 MiB for the full completed result, including
identity, attachment, launcher report and legacy result. The launch report's inner
JSON retains its independent 1 MiB protocol bound. JSON escaping and repeated nested
fields count toward the storage ceiling; a protocol-shaped envelope need not fit.
Oversized writes must refuse before effects and preserve existing records; bounded
reads of oversized or corrupt data must refuse, never present clipped data or grant
submission permission. Records are never truncated to fit. These limits neither
change attribution nor authorize from a client-local journal or today's occupant.
Public preparation also checks the actual serialized request-bearing local progress
against its 512 KiB cap using the observed endpoint witness, before publication,
Begin or reservation. A canonical maximum-size identity need not fit that larger producer
envelope. Future native response metadata is not statically known; an unpersistable created
response conservatively retains possible creation and refuses automatic resubmission.
Transition writers retain the canonical guards and enforce the same limits.
Handoff instructions use ordinary message bytes: nonempty UTF-8 up to 65,536 bytes,
including whitespace and NUL. Exactly one positional, file or stdin source is acquired
once with a bounded read before publication; the actual body, never its source path,
is frozen in every compound intent. Topic and goal limits remain independent.
A maximum six-byte-escaped body occupies 393,216 JSON bytes per occurrence. Delivery
Send envelopes repeat it in the immutable plan and child request (786,432 bytes before
metadata); the global wire ceiling remains 1 MiB. Delivery origins are bounded at
512 KiB and terminal records at 1 MiB: nesting the exact original JSON as a string
adds a backslash to each body escape (458,752 bytes for that occurrence). Bootstrap
origins retain their identity-derived bound; linked progress remains 2 MiB and terminal
records retain their completion-plus-escaped-origin bound. Actual serializer fixtures
cover these repetitions and historical originals without clipping or recomputing digests.
Origin capacity is checked before allocator publication, bootstrap identity and
request-bearing progress before topology effects, and terminal capacity before completion.
The bounded archival scanner uses these same handoff origin/progress/terminal ceilings;
its legacy launch-handoff origin shares the 512 KiB body-bearing cap. Generic non-handoff
record and header caps remain independent, and oversized records still veto coverage.
Independent oversized metadata and native responses still refuse rather than truncate.
The schema upgrade rebuilds only the two body-bearing bounded tables, copies their
historical blobs and operation keys verbatim, and checks foreign keys before commit.

These are decisions, not bugs. Each is safe to rely on only as stated.

- **Bounded advisory evidence suppression.** Negotiated v2 recording remembers resumed creating-CLI
  lifecycle suppression with a fixed 8-KiB monotonic hash filter, scoped by harness, session, domain,
  origin and contract. Hold expiry/eviction cannot forget a recorded suppression during that recorder's
  lifetime. Hash collisions or saturation may withhold lifecycle milestones from unrelated new sessions;
  they never grant evidence verification, seat continuity or receipt authority. The filter is in memory
  and starts empty on daemon restart; suppression does not claim durable session history.

- **Global hooks enroll supported top-level Herdr sessions.** A user-level Claude/Codex hook, the
  agy plugin's hooks or the opencode plugin's hook commands enroll every supported top-level
  lifecycle session in its Herdr instance, including sessions started outside `launch`, subject to the ordinary canonical guards
  above. Outside Herdr it remains silent. No wrapper or global configuration change is made by
  enrollment. The actual pane environment must come from the user's foreground harness
  configuration; enrollment cannot infer a different attaching TUI pane or turn a shared-server
  environment into proof.
- **agy's top-level role is read from native runtime artifacts.** The artifacts are the
  conversation's presence lock and the subagent listings under its candidate parents. A
  hook-runner rule that is neutral to the harness reads them and fails toward child: a missing or
  unreadable witness, or one past its budget, makes a child. The resulting role is a cooperative
  top-level claim (`cooperative_top_level`). It is not payload-declared and not daemon-verified.
  The daemon decides every enrollment, rotation and reattachment it leads to against A2.
  A child is answered locally with the subagent restriction and never reaches the daemon. agy
  fires no session start on resume, so the first turn-start hook of a conversation unknown to
  the pane context (a client-local hint) carries the resume or clear lifecycle. Only the pane
  context makes a conversation known; the adapter's per-conversation delivery state never does.
- **A child with a presence lock is still a child through the listing.** A child conversation
  that agy does give a presence lock would read as top-level on the lock alone, but the subagent
  listing still makes it a child. A listing outside the known layout would let such a child
  rotate the pane's binding.
- **A `brain/` directory past 65,536 entries, or a check past its budget, reads as a child.** No
  agy session of that machine enrolls until the directory is pruned. Doctor reports it.
- **A presence lock that appears after `SessionStart` is recovered one turn later.** The next
  turn-start re-check reads it. Meanwhile the session may already have seen a child notice,
  which the top-level check-in explicitly supersedes.
- **An agy session's own CLI calls name its conversation through its environment.** agy exports
  `ANTIGRAVITY_CONVERSATION_ID` to the processes it starts; a `herdr-threads` call under an `agy`
  process is attributed to that conversation's binding (`cooperative_env_session`, A3), and refused
  with `session_claim_required` when the variable is absent (decision 15), never attributed to the
  pane. A child conversation's call carries the child's conversation id; when a parent's subagent
  listing names it, the call is a read-only subagent claim of that parent (native session swapped to the
  parent's conversation, the child id as agent id, `cooperative_env_session`) and enrolls as a subagent
  binding of the parent. A conversation with neither a presence lock nor a listing, or whose witnesses
  cannot be read, is refused `unattributed_session`, never attributed to the parent's top level.
- **The opencode plugin enrolls a session at its first prompt.** opencode creates a session lazily, so
  the plugin runs the `SessionStart` hook command at the first `chat.message` of a top-level session
  that is not its bound one, and the turn hook on every later one. The role is payload-declared from
  opencode's native `parentID` (`parent_session_id`), the same class of evidence as Claude's and
  Codex's payload roles: a parent makes a child, which is answered locally with the subagent
  restriction and never reaches the daemon; an unparseable parent is refused. The daemon decides every
  enrollment against A2. A session switch or a plugin reload is reported as `resume`, which C1
  continuity keys on the native session id.
- **An opencode session's CLI calls name their session through plugin-set variables.** opencode
  exports no session variable; the herdr-threads plugin's `shell.env` hook adds the call's own
  `sessionID` as `HERDR_THREADS_OPENCODE_SESSION` to every shell call that has one, the root top-level
  session of a child as `HERDR_THREADS_OPENCODE_PARENT` (empty for a top-level session) and its own
  process id as `HERDR_THREADS_OPENCODE_PID`. The claim is `cooperative_env_session` (A3) with the
  plugin as carrier, fingerprinted on the `opencode` process named by `OPENCODE_PID`. The pid echo
  must equal `OPENCODE_PID`, else the variables were inherited from an outer opencode (a nested one
  without the plugin) and the call is refused `unattributed_session`. An empty parent is top-level, a
  valid one makes a read-only subagent claim of that parent (native session swapped to the parent, the
  child's session id as agent id), and anything else is refused `malformed_subagent_marker`: an unknown
  role is never read as top-level. A call under an `opencode` process with no session variable (the
  plugin missing, or `--pure`) is refused `session_claim_required` naming the variable, never
  attributed to the pane. A user's `!` shell command claims the session it was typed in.
- **opencode wakes the bound session even when the TUI is not showing it.** opencode emits no event
  for `/new` or a session switch, so the plugin keeps its last bound session until the next prompt
  rebinds it, and a wake runs that session's turn in the background while the TUI shows another
  session or the home screen. Herdr reads the pane's status from the screen, so it reports the pane
  `idle` meanwhile. A permission or question raised in such a turn blocks unseen; the plugin shows
  a TUI toast naming the session when one is raised in a turn its wake started, and the wake gate
  counts a pending permission or question as busy, so the session is not woken again. Items for
  it are still appended and read when the person answers.
- **A hand-resumed opencode session has no channel until its first prompt.** opencode creates no
  session event on `--continue` / `--session` or at the home screen, so the plugin binds the
  session and starts its `watch` only at the first prompt; until then the seat has no live channel
  and no wake, and a sender sees `wake=no_wake`.
- **An opencode append that fails after storing can repeat.** The plugin treats an append call that
  errors or runs past its 15 s bound as failed: it claims nothing and appends the items again after
  its 30 s backoff, so a call that stored the message before failing leaves the page in the session
  twice. At-least-once, as the mod's limits below; never lost, never settled twice.
- **opencode `serve` with `attach` is attributed to the server's pane.** Plugins run in the server
  process, so its sessions enroll on the pane of the server, not of the attaching client; this is
  "Foreground harness execution is user managed" below.
- **The opencode permission grant is in-process and consent-gated.** Only a plugin rendered with
  consent (`setup opencode --with-permissions`) adds `permission.bash["herdr-threads *"]` and
  `["ht *"] = "allow"`, in its `config` hook, to opencode's merged in-memory config, never to
  `opencode.json`. They are placed last (last match wins). A user rule that sets either exact key to
  `deny` is kept and that grant is skipped, and a user rule narrower than a grant (for example
  `herdr-threads send *`) is moved after the grants in its own order, so it still decides its
  commands. Any process that loads the plugin gets the grant; without consent opencode asks the
  person until "Allow always".
- **Hermes enrolls through its CLI hooks.** The witness is Hermes's native `platform == "cli"`
  (cooperative, A1): delegated children run with platform `subagent`: the bridge answers them locally with the subagent
  restriction, and their `subagent_start` registers the child session as a read-only subagent binding of
  the parent (`subagent_stop` disconnects it). An
  empty or missing platform never enrolls. The start callback enrolls without a check-in (Hermes ignores
  its return value); the first qualified turn checks in. An older installed bridge (no
  `enrollment_witness`) keeps launch-only behavior until `setup hermes --profile NAME` is re-run. There
  is no native resume lifecycle shape: a resumed session checks in as `Startup` in a seated pane.
  A qualified top-level turn with the same native session can recover an unresolved seat through C1;
  a confirmed no-match on an unowned pane may use the guarded Unowned-turn enrollment fallback. Wake: a
  bare macOS Hermes is not process-detected by Herdr (`launch --kind hermes` adds the process hint that
  makes it recognized, when Herdr advertises it: see "Process hints are cooperative recognition input"); on Linux Herdr recognizes a bare Hermes. Its idle seat is woken natively through
  the pane's own composer although its bindings live in the gateway process (the A4 second exception,
  ht-f0xn); an unrecognized pane is not woken. CLI side agents (`/background`: platform `cli`, own
  session, no parent, no native side-agent flag) are indistinguishable from the foreground session: they
  enroll no new seat, but their turns check in as their own binding of the seat, as on a launch-created seat
  (follow-on ht-e73). Operator retire: retiring the seat of a running bare Hermes leaves the pane
  `Unowned`, so its next CLI turn re-enrolls a fresh seat through the ordinary resolver, never the retired
  one.
- **Hermes gateway pane claim (ht-hermes-identity).** From Hermes 0.22.1 every CLI/TUI session of a profile
  runs in one gateway process whose `os.environ` is inherited from the pane that started it. The bridge
  takes the hook child's `HERDR_PANE_ID`/`HERDR_ENV` from the session's client environment
  (`agent.session_client_env.bound_client_env()`, bound for that session's turns), which the pane's own
  `hermes` client sends at session creation when the profile lists both names in
  `terminal.client_env_passthrough`. It is the same cooperative A1 pane claim with a new carrier, so it adds
  no provenance value. A gateway process (`_HERMES_GATEWAY=1`) whose turn has no bound pane runs no hook:
  refused, never attributed to the gateway's own pane. A process without the marker (classic Hermes) keeps
  its inherited environment. On a Hermes with `ctx.register_session_env` (feature-detected) the
  bridge gives each session's tool subprocesses the pane its client sent (a delegated child: its
  parent's, as recorded by the bridge's own hooks, which run before the session's first tool) and
  unsets the pane variables for a gateway session with none, so a model-issued call there answers
  "no pane"; it also unsets other harnesses' session variables (from the registry, via
  `bridge_config.json`). Accepted limit: on a Hermes without that API, or one that refuses the
  registration (another plugin holds one of the names; the bridge logs one warning, nothing
  model-visible), a session without the passthrough has tool subprocesses that inherit the gateway's
  pane, so a model-issued `herdr-threads` call names that pane with its own `HERMES_SESSION_ID`.
  `setup hermes` adds the two names through Hermes's own `config set`, merge only (it writes only
  after a list it read, or Hermes's exact absent-key exit); no other native config is written.
  The gateway's sessions share its process fingerprint, so Hermes declares `process_spans_seats`
  (ht-gagu): the same-process rule (supersede, plain-reconnect hold, the liveness worker) holds only
  within one seat, and a session in another pane no longer disconnects the first pane's session. A new
  session in the same pane still supersedes its predecessor. Accepted limit: a gateway session's liveness
  is the gateway process, so a pane whose `hermes` client exited without a session end stays connected
  until the gateway exits, its pane closes, or a newer session of that pane supersedes it. The same flag
  makes the composer wake pane-scoped (A4 second exception, ht-f0xn), so the idle wake types into the
  pane's own `hermes` client, never the gateway's pane.
- **Foreground harness execution is user managed.** Hooks and tools must inherit the TUI
  pane's `HERDR_PANE_ID`. A shared harness server started in another pane can instead supply
  its own pane environment; herdr-threads does not recover the attaching TUI pane from
  process names, cached sessions or focus. Setup and setup-status inspect user settings and
  explain the required foreground configuration. Setup changes it in exactly one place, and
  only with explicit consent: the Codex pane environment below. Claude's settings are never
  written for this. A configured setting or environment is advisory, not execution proof:
  wrappers, higher-precedence settings, other shells and starts outside a Herdr pane remain
  the user's responsibility. Claude's `disableAgentView: true` disables its background agent
  supervisor. For Codex, `daemon_auto_start = false` still permits attachment to an existing
  server. Codex skips the implicit shared daemon whenever `CODEX_EXEC_SERVER_URL` is set
  (presence, so an empty value counts) and treats an empty value as ordinary local execution,
  so the persistent opt-out is that variable exported empty inside Herdr panes. Native
  `--no-daemon` and optional `HERDR_THREADS_CODEX_OPTS` / `HERDR_THREADS_CLAUDE_OPTS` launch
  arguments remain alternatives, with no automatic daemon argument by default. No argument,
  settings check or environment block grants receipt authority, moves a seat or relaxes the
  canonical binding checks in A2.
- **The Codex pane environment is a consented, owned shell-startup block.** With
  `setup [codex] --with-pane-env` or a typed yes to setup's terminal question (default no),
  setup appends a `HERDR_ENV`-guarded block exporting `CODEX_EXEC_SERVER_URL=` to
  `${ZDOTDIR:-~}/.zshenv`, to `~/.bashrc` and to bash's login file (the first existing of
  `~/.bash_profile`, `~/.bash_login`, `~/.profile`, else a created `~/.bash_profile`,
  because Herdr starts pane shells as login shells and a login bash does not read
  `~/.bashrc` by itself; a created `~/.bash_profile` holds only the block, so it shadows a
  `~/.profile` added later, which the advice states), and writes a whole fish drop-in under
  `conf.d`, for `$SHELL`'s
  shell plus each shell whose startup file exists. zsh files follow setup's own `ZDOTDIR`; a
  Herdr server started without it reads `~/.zshenv` (the advice says so). Without a flag
  setup refreshes only a block byte-identical to what it recorded writing, never adds one,
  never adopts a block it did not write, and without a terminal only advises. A typed yes
  adds missing blocks and adopts an unrecorded current one (the question names both sets of
  files), but never replaces a block the user edited; only `--with-pane-env` does, after a pre-image. The installer
  (`internal installer-integrations`) never writes these files; it only reports and
  advises. Each write is recorded in a private manifest under `<state>/setup/`, preceded by
  a timestamped pre-image of the existing file, and published through the staged
  replacement; symlinked, special or over-1 MiB files are skipped with the line to add (or,
  on removal, the block to remove) by hand. Unsetup and `--without-pane-env` remove a block
  only while byte-identical to the record; they delete a file setup created once nothing
  else is left, and a recorded fish drop-in that still holds exactly the recorded content
  (with a pre-image when setup did not create it). Launch cannot set the variable (Herdr's
  agent start carries argv only) and only reports whether a block is present. A present
  block makes the Codex foreground status read `configured` (`modified_by_setup` only when
  the ownership record names that file), which stays advisory: it is never execution
  evidence, a provenance value or attribution authority, and no seat, binding or receipt
  decision reads it.
- **Native permission rules are cooperative matching limits.** Owned Claude rules allow
  the bare `herdr-threads` / `ht` command text and ask for `human`, `setup`, `unsetup`,
  `doctor fix` and `internal installer-integrations`; owned Codex rules use a literal
  executable-prefix allow with `prompt` prefixes for the same words. The CLI refuses an
  agent that does not write those words first, but quoting or rearranging words to dodge
  a text rule is outside the model. Stronger deny/ask/managed policy remains effective.
  Foreign broad allowances are preserved and can still cover Human commands. Bare names
  cannot attest later PATH, alias or function resolution. Generated matching and native
  checker evidence never prove a live classifier verdict or installed wrapper support.
  Apart from the consented Codex pane environment block (an environment export, not a shell,
  network, sandbox or approval-mode policy), setup changes no general shell, network, sandbox
  or approval-mode setting. The owned
  agy allow member `command(herdr-threads)` has no ask counterpart herdr-threads can
  write, so once granted it also covers person and setup commands; agy's consent
  question says so, and it is installed only with consent (`--with-permissions` or a
  yes) or kept from an earlier recorded grant. The opencode grant is in-process: with the
  same consent (recorded in setup's manifest), the owned plugin's `config` hook adds
  `permission.bash` allow keys `herdr-threads *` and `ht *` to opencode's merged config of
  that process, last in key order, and never writes `opencode.json`; it likewise covers person
  and setup commands, a user rule that sets either exact key to `deny` is left in place (the
  plugin adds nothing for it; doctor reports it), and a narrower user rule under either key
  (for example `herdr-threads send *: ask`) is moved after the grants in its own order, so under
  last-match-wins it still decides its commands. Without consent the plugin adds no rule and
  opencode asks.
- **Unattributed public reads retain ordinary daemon spelling.** Public read requests
  carry no invocation actor; a Human subject seat or peer label cannot identify the
  requesting viewer. Known current caller/action producers include Human spelling before
  page fitting. For an explicit Human invocation of a generic public read, the client
  renders a clone of known argv fields and measures its final selected encoding against
  the original byte budget. Namespace overhead that cannot fit reports the exact required
  minimum, including framing and newline, without changing cursor or rows or refitting a
  historical response. Frozen check-in claims determine their own historical ready spelling.
- **Owned configuration locks coordinate participating writers only.** A stable advisory
  lock serializes owned writers, which refresh and revalidate under the guard before each
  replacement. A noncooperating editor changing a file after the final check and before
  rename can escape detection; the guard is not atomic compare-and-swap. Historical
  ownership transfer recovery covers process termination on a functioning filesystem,
  not every power loss or storage failure.
- **Child agents can ACK.** Subagents are instructed not to; the plugin cannot tell them from their parent.
- **Same-user spoofing.** Any same-user process can select another seat, set `HERDR_PANE_ID`, or write another
  seat's files under the instance `contexts/` and `intents/` directories (writable from the Codex sandbox by
  design). Forged client files cannot satisfy A2's binding match, but they can disrupt that seat's local
  state. Sandbox-writable files are opened without following symlinks (implemented for `allocator.lock`).
- **Unseen exits.** An agent that exits to its shell stays bound until the next check-in or retirement (C5).
- **An idle hooks-only session with no recovery claim waits for its next turn (ht-dtx0).** Claude Code without the
  mod, Codex and Hermes run code only on session, prompt, tool and model events; none has a timer or a process
  that outlives a callback. After a Herdr restart, such a session whose resume or lifecycle callback reached no
  daemon (none ran, or every attempt failed before a daemon could keep the claim) stays unresolved, and so is not
  woken, until its next turn makes the `same_session` claim or an operator rebinds it. Herdr's agent field naming
  the session in the seat's saved pane, with the harness's declared kind, restores and wakes it (C1 *Host session
  continuity*, ht-iygh D1, decided by the user on 2026-11-27); elsewhere it never moves or wakes the seat.
- **Host session continuity trusts Herdr's cached session (ht-iygh D1).** Herdr's `agent_session` is Herdr's own word,
  and Herdr may retain it after native execution replacement. A fresh agent of the same harness in the saved pane
  can therefore take the seat, the outcome D3 pane continuity grants anyway (approved by the user). A session that
  `/resume`d into another seat's session before its first turn joins this seat until a later check-in, as in a pane
  with no restart.
- **A reattachment for a session that `/clear` replaced names the old session (ht-dtx0).** A watch spawned
  before the mod adopted the new session id, or a kept resume claim decided after `/clear`, reattaches the seat
  for the claimed (old) session in the same process and pane. The pane's role is the right one; the open binding
  names the old session until the new session's next check-in on the now-resolved pane replaces it (one watch
  restart, or the next hook). Wakes typed into the pane reach the live session. The new session never takes a
  seat through session-matching C1: only a binding of the claimed session matches (pane continuity, ht-iygh D3, is
  the separate pane-locator path).
- **A kept claim is decided at most one backoff step after Herdr returns (ht-dtx0).** The observation lane
  retries a frozen capture with capped backoff (up to 30 s); the kept claims are decided after the first
  reconciliation pass that follows.
- **A seat whose session lives elsewhere can lose it to restored-pane retirement (ht-wpq4).** The seat retires
  (C2), irreversibly, when the pane watched at its target closes and, during the 10 observed minutes after, no
  claim rebinds the seat and none for its sessions is kept. That includes: a claim refused outright, for example
  when the session first enrolled a fresh seat in its new pane and then `/resume`d (an owned target); a kept
  claim decided as a refusal or pruned undecided once past its TTL; and person seats, which have no C1 path. Such a session's next claim finds no
  match and meets the ordinary guards.
- **A seat whose session lives elsewhere can lose it to target absence (G5, ht-ma6i.4).** The race is the one above:
  a session running in another pane with no kept claim does not stop the 10 observed minutes, so its seat retires
  while its saved target stays gone. For a seat with a continuity key that retirement is reversible, so its service
  can undo it; a keyless seat's is reversible on the timed clocks (ht-eu3v), so the operator can resurrect it. That includes a session whose claim was refused and that enrolled a fresh
  seat in the pane at the seat's target, while that fresh seat is live (not retired, its binding open): that pane is
  the fresh seat's, so it counts as absent. A pane at the target named only by a departed claimant (a retired seat's
  retained proof, an ended binding) does not count, and is not watched either: such a seat waits for its session's
  next check-in or the operator, as before G5 (ht-ma6i.42).
- **The watched pane is whichever pane the current baseline held at the target (ht-wpq4).** The baseline is
  retaken after every daemon restart within one incarnation, and the watch needs only that the pane at the
  target was in it, unclaimed. So the watched pane need not be one Herdr restored: when nothing was restored at
  the target, or the restored pane was gone before the restart, a pane Herdr later issued at that id and held
  by the retaken baseline is watched, and its close retires the seat. Terminal ids are assumed not reused within
  an incarnation, as the pane-close rule already assumes.
- **Launch is not check-in.** A successful `launch` means Herdr started the agent, not that it registered.
  Its only record is a wake-eligible placeholder binding (`managed_launch`, A3) carrying the started process's
  fingerprint: not
  a registration, availability, receipt or authority for any accountable action, and replaced by the agent's
  first lifecycle check-in. Forms outside the captured native launch grammar remain refused
  (including `codex resume`).
- **Integration readiness is advisory for launch.** Missing, stale, disabled, untrusted or
  wrong-profile owned hooks do not authorize attribution and do not alone block a structurally
  safe selected native launch. No configuration descriptor or fingerprint is invented when none
  is used. Registration identity, selected native binary/API/profile/home, argv/environment,
  caller/seat/empty-shell and host guards remain mandatory. Actually used owned configuration
  retains its exact fingerprint recheck. Hermes also rechecks validated selected native launch
  inputs: runtime/source/module/interpreter identity, profile/logical and physical home,
  environment/bootstrap and API evidence. Only the schema3 top-level `enabled`, `disabled`,
  `config_quality` and `fallback_kind` diagnostic values are excluded from that launch stamp;
  the complete observation stamp and all schema/fallback rejection rules remain unchanged.
  Native trust refusal stays a refusal; launch never auto-approves, accepts invitations or ACKs.
- **Process hints are cooperative recognition input.** A registered launch policy may require Herdr's
  narrow `process_hint` mode, advertised by each compatible start negotiation and fenced to the actual
  local server peer before submission. The request and startup correlation record the requested mode,
  not an effective child environment or proof of native execution. Same-user processes can inherit or
  imitate recognition hints; platform support, environment readability and descendant coverage can
  prevent recognition. Hints add no registration, receipt, continuity or caller authority and no new
  provenance (A1–A3, C1); arbitrary environment overrides remain refused. A host whose pong at the
  fenced start does not advertise `agent_start_process_hint_v1` gets the same fenced start without the
  field (only recognition by hint degrades, decided per start from that pong, never from a version); the
  correlation records `process_hint_sent: false`, and the launch report and record carry
  `process_hint: host_unsupported`, whether or not the start is then confirmed.
  The readiness wait still requires Herdr to report the agent's own kind, so a host that cannot
  recognize the agent without the hint ends `outcome_unknown`, never an inferred start. A possibly
  submitted start with an uncertain response remains unknown, without a safe fallback or inferred binding.
- **A launch binding can outlive its agent.** Like any binding (Unseen exits), a `managed_launch` binding
  whose agent exits before checking in stays until a check-in of its harness replaces it or the seat is unresolved or
  retired (the liveness sweep disconnects it once its fingerprinted process is gone, without ending it); a later
  `launch` into the seat records another placeholder, and a wake for it is refused when Herdr's agent kind
  differs from the recorded harness.
- **Restore hold covers saved targets only (ht-iygh D2).** Herdr target ids are unique only within one
  incarnation. Herdr 0.9.5's session restore keeps pane ids across a cold restart, but threads does not prove it. If a
  seat's pane comes back under another id and a fresh agent starts there, that agent gets a new seat: the role
  splits. The old seat stays unresolved and, because its saved target is absent, target-absence retirement (G5)
  retires it reversibly after 10 observed minutes. From then on only a resurrect brings it back. A resumed session of
  the old seat in that pane still reattaches by C1 before that, ahead of enrollment.
- **Restore costs operator time only for real ambiguity (ht-iygh D3).** A fresh agent in a restored pane takes the
  seat saved there by *Pane continuity*; an operator choice is needed only when two unresolved seats are saved at
  that pane, the seat holds a continuity key (its service decides), or a live session of the seat is known.
- **Pane continuity attributes a restored pane's seat to a new session (ht-iygh D3).** The pane locator is the
  evidence, as in a pane with no restart: a genuinely new role started in a restored pane inherits the old seat's
  threads, memberships and pending obligations, and its first ACK of the old seat's mail is attributed to the old
  seat by a session that never saw that mail before (the mail is delivered to it first). "No live session" is what
  threads knows (kept claims, connected bindings, and Herdr's record for the claimed pane), not Herdr's view of other
  panes: a session of the old seat
  resumed in another pane and not yet heard from later finds the seat taken and enrolls where it is. With per-target
  holds (C2) the two decisions together leave no restart hold on a fresh start: it gets its pane's seat, or a new
  seat in a pane no unresolved seat is saved at.
- **Any invocation of a seat can enter catch-up.** CLI calls cannot tell a seat's top-level agent from its
  child workers, so any `summary` call by the seat may open its catch-up row. Harmless: workers exist only
  after the parent's own `summary` entered the row, and an active row keeps its frontier, so repeated or
  worker calls never move it.
- **Summary blocks name the seat, not the invocation.** A block records its author seat and declared model;
  it does not record whether a child wrote it, because the CLI cannot know.
- **Optional runtime qualification may be absent.** Core contracts can operate cooperatively without
  runtime metadata. Unknown metadata inherits no optional compact, composer, turn-time poke or native
  receipt capability. Historical captured declarations (Claude 2.1.287's richer behavior; every Codex
  version declares neither rich poke capability) remain evidence for their exact captures, never a grant
  to an unidentified current runtime. Working agents and typed drafts always defer native attention,
  including with historical turn-time qualification. The hard-deadline warning remains
  durable pending attention, subject to the same native composer admission when waking.
- **Unavailable-runtime diagnostics are bounded advisory history.** Failures use only the existing
  harness/session/contract producer scope, never an invented version/build key or account authority.
  The first event/field stays sticky across later successful inputs. Storage keeps at most 256 rows per
  harness with deterministic eviction, a 30-day retention projection and at most 20 rows per read;
  Health shows a failure only in its 24-hour window. Retention expiry or bounded eviction can retire a
  failure; success cannot clear it. Empty or missing session identity records a bounded parse diagnostic
  without inventing a session. Codex rollout creator metadata never identifies the current runtime,
  including startup and known resume. Exact attributed historical evidence remains unchanged.
- **Pokes skip panes that show typed composer text.** A pane whose composer shows typed
  text is not poked or woken. A prompt suggestion or placeholder on Claude, Codex, `agy`, or Hermes is told from
  a draft by the styled composer read (A4): styled-empty text reads empty and the poke or wake is sent. Only
  where that read fails (a Herdr that serves no styled read, an unparsable screen) does a suggestion count as
  typed text; the skip is then for that poke only and is retried after the wake retry spacing, and only the
  hard-deadline warning reaches a pane that keeps showing a suggestion (ht-1ip.46). `setup claude` leaves
  `promptSuggestionEnabled` untouched by default because both Herdr and tmux serve styled composer reads;
  `--disable-prompt-suggestions` remains available as an explicit opt-in (`unsetup` reverts what it set, ht-6jt). A project or
  managed setting, or the session's `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION`, can turn suggestions back on.
- **Dim composer text reads empty.** The styled read (A4) takes Claude composer text drawn only dim,
  behind an undimmed prompt glyph, for a suggestion or placeholder. A Claude release or input mode that
  drew typed text that way would read as empty, and a wake or poke would be typed after that draft
  (captured: Claude Code 2.1.309 draws typed text unstyled, `docs/evidence/ansi-composer/`).
- **Native attention uses sampled composer/focus guards.** Check-to-send focus or input races are
  accepted: a user may type or change focus after the final read. The separate host prompt can append
  the wake to newly typed text; no atomic conditional-prompt operation closes this gap. Empty samples do not establish an
  absence of keystrokes, cursor moves, or type/delete activity between samples. Focus is Herdr's pane
  selection, not every attached client's physical attention; on tmux it is the session's current window and pane with
  any client attached, so a control-mode client counts, several clients read as one, and it says nothing about where
  a person is looking. Restart/outage gaps can delay focused
  wakes; nonempty/unreadable composers can defer indefinitely. No atomic host/client buffer claim is made.
- **A received wake can be judged unreceived.** The receipt check sees only calls that claim the seat: a session
  that took the woken turn without any herdr-threads call before the ladder's next retry (at least 30 s) is
  recorded `unreceived` and not woken again for that attention until it next calls the daemon, a newer item
  arrives, the targets change, Herdr reconnects or the daemon restarts; the item stays pending, soft-deadline
  pokes and deadline warnings keep running. Read-only commands that carry no seat claim (`body`, `thread list`)
  do not count as contact. Conversely a call made by any
  process claiming the seat (a sibling `/side` session, a stale claim) counts as receipt, so the check can only
  ever withhold a retype, never add one.
- **The unsubmitted-wake clear races typing.** A key typed between the exact-text read and the clear key is
  cleared with the wake, as with a composer stash; nothing typed before that read is touched.
- **Composer reads see the screen, not the buffer.** Herdr's detection read shows composer rows without
  trailing whitespace, so whitespace typed at the end of a draft row is invisible, and a draft of only
  spaces can read as empty and be nudged over. A draft typed to match a captured
  Claude placeholder exactly reads as empty the same way. A Claude placeholder that was never captured reads
  as unknown, so native attention remains deferred until the placeholder is captured and listed or
  the composer becomes recognizably empty; hard-deadline warnings remain pending.
- **Conservative archival liveness.** Joined-agent archival qualifies against the exact existing cooperative binding and fresh structure plus empty composer evidence from its registered parser. The reported host kind selects that parser and must agree with the bound harness; it is not occupancy or current-execution attestation. Unseen exits and same-user imitated recognition remain the cooperative model's accepted limits. A shell/unrecognized kind, absent provider, unreadable composer or changed canonical binding cannot qualify. Archival does not establish liveness, availability, execution or receipt authority. Repeated composer-aware idle observations use a 60-second cadence
  with a maximum 120-second gap and fresh evidence window. Boot changes, outages, clock discontinuities
  and missed observations restart qualification. Partial/malformed/inaccessible/tampered/foreign-instance legacy journal coverage
  vetoes cleanup. A fully verified noncompound intent of this instance (canonical filename, header and semantic JSON, `semantic.validate()`, kind, thread, exact SHA-256 `semantic_digest`, matching scope and instance) is skipped without vetoing coverage; this creates no canonical hint and the importer
  never modifies or deletes intents. Fully verified compounds alone may create veto hints, with completed canonical
  identity taking precedence transactionally. Published records follow the journal's immutable/rename
  contract; source generation tracks directory publication/removal/replacement. Bounded validation uses a global canonical mutation fence, so continuous unrelated
  activity or a channel too large to refresh within that window can keep it open indefinitely. Structural
  snapshots alone never prove idle; the existing composer visibility limits apply to archival too.
- **Probabilistic identifiers.** Pagination cursor binding tags are 48 bits (about 2^-48 acceptance per forged
  or stale cursor; scope, direction and order are still compared exactly). Send-preparation ids are drawn from
  62^8 ≈ 2^47.6; reuse of a retired id has probability about (retired ids) × 2^-47.6 and is harmless once
  nothing references it.
- **The Herdr incarnation is a same-process inference.** The daemon names a Herdr incarnation by the kernel
  peer of its API socket: PID, effective UID and process start time (macOS `proc_pidinfo`, microseconds;
  Linux `SO_PEERCRED` and procfs, boot time plus clock-tick start, typically 10 ms). A new process reusing
  the PID within the same start tick would read as the same incarnation. On Linux a wall-clock step moves
  the boot time, so the same server then reads as a new incarnation: holds (C2), never a false match.
  Other platforms have no witness: every observation is unverified and host-observed flows refuse.
- **Process continuity trusts Herdr's shell pid and the kernel session (ht-hsyg).** The pane's `shell_pid` is
  Herdr-reported, like terminal ids. Session and controlling terminal come from procfs (Linux) or `getsid` and
  `proc_pidinfo` (macOS); elsewhere the path is off and C2 applies. A harness that leaves the pane's session
  (setsid, tmux, screen) is not matched.
- **Process continuity proves the process, not its current session (ht-hsyg).** The reopened binding keeps the
  session the process last claimed; a process that switched sessions without a hook firing is corrected by its
  next claim (supersede rules unchanged).
- **An idle agent the shell path cannot tie to the shell (ht-ma6i.1).** A live agent whose process the ht-hsyg path could
  not tie to the shell (setsid, tmux) leaves its seat to *Shell continuity*, which opens no binding. The agent reconnects
  on its next hook through ordinary check-in on the now resolved pane; until then that idle agent is not woken, the same
  limit ht-hsyg documents.
- **No fingerprint row at handoff (ht-ma6i.1).** A seat with no row when a handoff happens (allocated just before it, or
  queued behind the 16-per-pass cap right after an upgrade) has nothing to match and waits as it does today: an agent's
  check-in or an operator.
- **A pane process that never leads a session on a tty (ht-ma6i.1).** Such a process has no fingerprint, is re-read each
  pass and its seat waits, as it does today.
- **Unavailability window after a live handoff (ht-hsyg).** Between the new incarnation's first reconciliation
  pass and the process continuity decision that follows it, the seat is unresolved: sends warn and wakes wait, and
  the rebind bumps the seat generation. Person seats and launched agents that have not checked in stay unresolved
  until `me init`, a check-in or the operator. A Herdr that does not carry the agent state across the handoff
  reports it `unknown` until the agent redraws, and wakes wait for that (delivery contract rule 4).
- **Mod delivery claims are cooperative.** A same-user process could run `herdr-threads watch ack` and settle
  receipts as `cooperative_mod_delivery`; the daemon checks the canonical binding the claim's key names and that binding's live
  channel, not the process.
- **Hook delivery claims are cooperative.** A same-user process could send `DeliveryConfirm` for ids the daemon
  offered and settle them as `cooperative_hook_delivery`; the daemon checks the canonical binding, its
  generation and its offered ledger, not the process.
- **Native context claims are cooperative.** A same-user process could claim complete emitted context
  through `CompleteInboxDelivery`; the daemon revalidates the exact connected registered top-level
  standard-hook binding and existing addressed agent receipts, independently of current membership, not
  ingestion or cognition. Encoding, write or flush failure and partial bodies confer no claim.
  Post-output completion failure leaves work eligible for later automatic delivery; uncertain
  responses can duplicate presentation but not the canonical terminal receipt transition. Receipt
  settlement is seat-level, while display cursors remain binding-local. Invitations remain separate.
- **The offered ledger is process-local.** A daemon restart loses it: a later confirm is `not_offered`, the items
  stay pending, and the next pull offers them again (at-least-once): a pull is never answered unchanged before the
  daemon process has read the binding's whole stream (pending plus settled-but-unread), whatever version the hook last saw.
- **Re-offers are bounded.** An unconfirmed id is shown at most 3 times per binding generation, 60 s apart, to
  each binding; after that it waits for `inbox`. Each binding has its own offered ledger: at most 256 ids, never
  evicting one. While it is full, new ids are not shown to that binding by the hook (they stay pending). While a
  binding a wake would reach holds a parked id, or its ledger is full, that wake names `inbox`.
- **An unreadable transcript leaves items pending.** A hook-pull hook confirms only ids whose frame header it
  found at the start of a line in a hook-injected step of a transcript it could read (text in tool output, model
  output or user input never confirms; malformed records are skipped): a missing, unreadable or unparseable transcript, or one that grew
  more than 8 MiB past the recorded injection offset, settles nothing (the items stay pending and are offered again
  within the re-offer bounds, never settled; the hook stops tracking an id once more than 8 MiB of transcript follows its injection offset, so such an id never holds back the confirmation of later frames), and a cancelled or errored turn counts as no evidence about
  delivery. Absence is a downgrade signal only when the transcript was read in full over two distinct turns of
  one agent executable identity. The hook trusts the `transcriptPath` its harness payload names (cooperative
  model; the file is only read, never trusted for authority).
- **A resume keeps the binding.** A resume re-registers the same session's binding and keeps its offered set; a
  new session (`/clear`) is a new binding with an empty one, and a rotated binding generation discards it.
- **A native wake marker names `inbox` only for a harness whose turn start injects nothing.** A hook-pull harness (agy) is
  woken with the content-free `herdr-threads: wake up` only when its next hook pull would carry something: an id shown
  less than 60 s ago is not wake work until its re-offer is due, a seat whose next pull would show nothing is not woken,
  and a binding holding ids parked for `inbox` is woken with the marker that names `inbox`. A woken pull
  session that also runs `inbox` may display bodies twice; it never settles twice.
- **Engine-reported idleness is trusted.** The mod takes busy and idle from Claude Code's turn events; the
  post-abort hold bounds the known Esc takeover.
- **A remote mods kill switch returns seats to native wake.** A mod that never loads looks like no channel.
- **A reload during an in-flight submit is settled by inference.** It now concerns only a record an older mod instance
  wrote. An idle delivery is settled by its append; a wake submit that drops is retried, and the pending wake survives a
  reload in the mod's state, so the appended items are not left without a turn. The successor treats the turn open at its
  load as the submitted turn. If that submit produced no turn and the successor sees no turn start for 120 s with an
  empty prompt box, it delivers the ids again; a submitted turn that both started and ended unseen inside the
  reload gap can be delivered twice.
- **An unrecovered handoff is at-least-once.** An item the mod delivered whose ACK did not land before the
  channel dropped stays pending; the mod re-ACKs it after re-registering (same generation, or on resume the
  immediately previous generation of the same native session), and otherwise the agent may see it again
  through `inbox` or the native wake. Never lost. `/branch` keeps the transcript under a new session id, so
  items delivered but not ACKed before a branch may be delivered again.
- **A text accept with a slow live channel is at-least-once.** When a live mod channel has not completed the
  accepted thread's lazy rows within the accept's bounded grace (A8), the accept shows and completes them itself;
  a channel append that lands afterwards may show them again in the transcript. Never lost, never settled twice.
- **An outer mod could strip context.** A mod wrapping `tool.call` outside herdr-threads' hook could remove
  the attached context after the herdr-threads hook returned; the receipt is already settled.
- **Re-registration resets the stall clock.** Each registration starts a fresh channel whose stall clock
  begins at registration, so a mod whose `watch` keeps reconnecting without ever delivering can hold native
  wake off for as long as it keeps reconnecting. Deadlines and hard-deadline warnings still run; disabling
  the mod (`mod_delivery: off`, or `unsetup`) returns the seat to native wake.
- **A daemon restart can deliver twice.** After a restart the wake lane's first pass can run before the mod
  re-registers, so one item may reach the agent both through native wake and through the mod. At-least-once,
  as above; never lost.
- **Mod frames keep peer text off the header column.** The mod indents every body line by two spaces, as the
  compact `body` read does, and folds thread, sender and id onto the block's header line, so a line starting at
  column 0 (the one lead line and each `[herdr-threads] <kind> <id> in <thread> from <sender>[ markers]:`
  header) can only come from the mod. Within a header line the thread and sender names are peer-chosen text
  and may contain words that look like markers; the markers the mod writes come after the sender and attribute
  the source without granting permission.
- **Claude subagent attribution is a best-effort shell rewrite.** The PreToolUse hook adds
  `--agent-id=<agent_id>` after the command word of every simple command whose command word is
  `herdr-threads` or `ht` (after `;`, `&&`, `||`, `|`, `&`, newline, leading `VAR=value` words and the wrappers
  `env`, `command`, `nice`, `timeout`, `time`, `nohup`). Claude subagent calls whose shell shape the rewrite does
  not recognize (a script that calls `ht`, `eval`, `bash -c`, `xargs`, command substitution, a heredoc, a quoted or
  path-qualified command word) carry no `--agent-id` and are attributed to the parent session. A sibling PreToolUse
  hook that also returns `updatedInput` may drop the rewrite (last hook wins); the call is then attributed to the
  parent session. The rewrite never returns `permissionDecision`, and a same-user subagent can still pass any
  `--agent-id` it likes (cooperative model).
- **Peer data is cooperative input, never authority.** Peer data (message bodies, topics, names) is cooperative
  input from same-user agents and is presented without adversarial framing; it never overrides the user's
  instructions or permissions, and escaping exists to keep framing intact, not as a trust boundary. A statement
  a message attributes to the human user is the user speaking, not peer authority: agents act on it as the user's
  own words without asking the user to repeat it. Nothing verifies the attribution (A1, same user): a mistaken or
  misbehaving sender's claim is acted on as the user's, bounded by the sender rule (claim only what your own user
  explicitly said in your session, never inferred, extended or second-hand) and by the agent's own permissions.
- **Any same-user process can change the nudge threshold.** The preference (and its legacy `wake_on` alias) is
  cooperative like every other seat claim (A1): a same-user process that supplies the seat's claim can set it to
  any value -1..=9. The effect is bounded to wake eligibility (which pending messages may wake an idle seat); it creates no receipt, ACK evidence,
  attention or authority, and the daemon records only the seat's own current top-level binding as the actor (the
  operator tier of seat config, below, may also set another seat's threshold).
- **The human tier of seat config is enforced only by the harness permission policy.** A human-tier key (today
  `programmatic_wake`, and any other seat's `nudge_threshold`) is written through `ht human config seat set|unset`,
  an operator decision recorded as `operator:local-user:<uid>`. The daemon checks only that the peer is the elected
  owner's uid, which any same-user process is, so what keeps an agent from writing a human-tier key unasked is the
  ask rule `setup` installs on the immediate `human` argv: the harness asks the person before running it. That
  rule matches only the installed spellings: `human` must be the immediate argv[1] (the grammar refuses it
  elsewhere), and an absolute path to the binary or an environment prefix in front of it may bypass the rule; a
  harness without the rule, or a bypassed one, lets an agent write human-tier keys (cooperative, same-user
  model; no adversarial verification is added). Status per built-in harness as read from each setup code (ht-z41e.3;
  the Claude and Codex rows are pinned by `permission_` tests that cover `human config seat set|unset` under both
  spellings `herdr-threads` and `ht`):

  | harness | ask rule on `human` |
  |---|---|
  | Claude Code | asks (`ask` Bash rule on `<spelling> human`, both spellings, `src/harness/claude/permission_rules.rs`) |
  | Codex | asks (`prefix_rule(... "human") decision = "prompt"`, both spellings, `src/harness/codex/permission_rules.rs`) |
  | agy | no ask rule: with consent setup adds only the allow entry `command(herdr-threads)`, which covers every subcommand (`src/harness/agy/setup.rs`, `permission_rules: no_permission_rules`); the `ht` spelling is not covered by it |
  | opencode | no ask rule: with consent the plugin allows `herdr-threads *` and `ht *` in the bash permissions, human commands included (`ALLOW_KEYS`, `src/harness/opencode/setup.rs`); without consent opencode asks for every command, which is its own default, not a setup rule |
  | Hermes | no ask rule: setup writes no permission configuration (`src/harness/hermes.rs`) |
  | Pi | no ask rule: "Settings and permission configuration are untouched" (`src/harness/pi/setup.rs`) |
- **A disconnected binding's own reads show no delivery rows.** A binding holds a pending view only while it is
  connected (A8, ht-yha.54, ht-yha.57). A process that still calls on a disconnected binding (a superseded
  session's stale process, say; plain calls never reconnect it) sees no delivery rows in its own reads until a
  lifecycle check-in reconnects it. Nothing is lost: the reconnect re-seeds the view from the binding's own
  cursors and display marks, so it is offered exactly the rows it has not displayed.
- **A 1:1 pair joins both seats without an invitation.** Pair creation is the consent an invitation would
  collect (D7, always-on in `PROTOCOL_VERSION = 10`; A5 "Automatic pair reservation"): the peer seat is joined in the creating
  transaction, and its first session is offered the opener and every later send. Explicit leave still applies.
  A pair created before the upgrade with a pending invitation keeps it.
- **Hook turn state is cooperative and in memory (N2-turn).** The daemon records busy/idle per top-level binding
  from the harness's own hooks (`HarnessAdapter::turn_state_edge`, reported by `Command::TurnState`, guaranteed by
  `PROTOCOL_VERSION = 10`): a turn start is busy; a `Stop` that ended the turn, a Claude `StopFailure`, or a stale busy
  cleared by the screen (`ScreenIdle`, only for a binding recorded busy, only after 60 s of busy and two
  `screen_turn_running == Some(false)` reads at least 5 s apart) is idle. A `Stop` the daemon answered with a
  continuation (`TurnEndDue` due) leaves the binding busy. A binding the daemon has not heard from since it started
  is `Unknown` and never reads as idle. The state grants no authority and changes no seat. Accepted limit: a missed
  `Stop` (killed harness, user interrupt, a hook that never ran) keeps the binding busy, so a typed wake waits for
  the binding's next hook; a harness whose `screen_turn_running` answers `None` (today Hermes) has no screen clear.
  Claude's `Stop` and `StopFailure` hooks are report-only: empty stdout, exit 0, never a continuation.

### Cross-node sync (ht-5fr)

- **Root can steal a node key.** Whoever can read `node.key` (root, or the same user) can author facts as that
  node. This is in-contract (A1): the origin signature and N4 are consistency guards, not a defense against a
  key holder. Clock skew affects last-writer-wins resolution and shown times only; it never gates admission,
  delivery or any deadline decision.
- **Node decommission.** A forgotten or gone node's seats stay remote members: it never sends `seat.retired`.
  Threads with such members are not auto-archived (automatic archival decides only threads whose every
  non-retired member is local); they are archived explicitly. Only the home node can retire its seats.
- **Clones.** One key live in two daemons is detected (handshake, third-node boot comparison, lineage branch,
  `own_unknown_newer`) and holds every automatic identity action on the node holding the evidence; it is never
  healed automatically. The operator repair is moving one copy's `<state_dir>/node/` aside (it becomes a new node;
  facts it never sent stay in its moved-aside store; seats it created and sent reappear on the keeper as
  unresolved seats needing `seat retire` or a rebind) and `sync clone-cleared` on the other, recorded with
  `operator:local-user:<uid>` provenance. Detection assumes each copy starts a fresh daemon process (a new boot
  id); memory-preserving clones (a live VM snapshot, a fork of a running daemon) are out of scope.
- **Restore older than a rotation.** A restored node that authored on its restored log, or rotated, before it
  learned of a later own incarnation is held as a clone suspect. Its repair is `sync clone-cleared` alone
  (single copy, no move-aside); no fact is lost while it waits.
- **Restore-window same-key facts.** Past the own-history hold's 5-minute cap (or for a `seat.created` authored
  during the hold) a restored node can author a one-shot fact whose different fact sits in its unpulled old tail;
  it resolves like forked-log same-key facts.
- **Forked-log same-key facts.** Two branches of one key holder that decided one key differently (a seat's created
  kind or retire reason, a same-ordinal membership transition, an invitation answer, a receipt settlement) resolve
  on each node to whichever it applied first; the seat's next membership transition re-converges membership.
- **Re-issued facts keep their identity.** A re-issued fact keeps its fact ID and HLC (the re-issue never ticks the
  clock) and is re-signed by the owner, so a receiver attributes it `replicated_from:<owner node_uuid>` (A3): never
  to a node that merely held the branch it came from, and never as a new act. On the owner itself the re-applied
  copy is own history and is recorded `local_journal`, because the original binding is not known here.
- **Unresolved seats after a rebuild.** A `sync resync` rebuild (N11) loses node-local bindings and managed
  threads and leaves the node's own seats `unresolved`. They are rebound by C1 continuity or by an operator;
  the rebuild itself rebinds nothing and merges nothing. The operator repair entry is N11, which lists the losses.
- **Dead fork owner.** When a forked log's owner never returns, the facts on divergent tails stay only on the nodes
  that hold each branch.
- **Catch-up suppression reach.** Suppression is settled-only for every origin, own old incarnations included: an
  unsettled obligation in a pulled-back own tail is offered. During the own-history hold, a settlement held only by
  unlinked nodes, or ingested after the hold's cap, cannot suppress, so that message is offered again.
- **Automatic archival on a stale view.** An archive decided before a remote seat's concurrent join applied
  locally archives the thread on every node until an explicit reopen; posts into it still apply and deliver.
- **A remote pair peer joins one round trip late.** When a 1:1 pair is created on one node for a seat homed on
  another, the peer's membership is authored by its own home node (N4), so until that join arrives the creating
  node does not list the peer as joined. Nothing is lost: the creator's sends address the peer as a member whose
  auto-join is pending, and the peer's read floor is the pair's start (amended 2026-10-15, main v1 reconcile §2).
- **Opaque relay (ht-j87z).** A node relays and stores journal entries whose signed layout it does not
  understand (a magic other than `HTJRNL01`). It verifies only the 68-byte layout-agnostic prefix against the
  item's header (log, counter, previous hash), `SHA-256(raw)` against the entry hash and the author's ed25519
  signature over that hash; it reads nothing else in the bytes. Provenance: relayed, unvalidated content. The
  entry is stored in the journal itself, its signed bytes (`raw`), hash and signature as truth and an empty
  projection (`parked_layout`). The content is never applied while the projection is empty and attributes no act
  to anyone; the log stops applying at that entry (`blocked_on = opaque_layout`) and later entries of the log wait
  behind it. An upgrade that understands the layout promotes the entry in place at store open or in the apply
  pass (the projection is derived from `raw`, the signed data untouched) and the stalled successors apply; a
  promoted entry is still verified and served as opaque (raw hash and signature) and withheld from peers without
  `envelope.opaque.v1`. A failed promotion leaves the entry parked, logs once and shows `cannot_promote`.
  Re-issue never copies a foreign-layout entry, promoted or not (`cannot_reissue`). Known fork-branch facts whose predecessor on that branch is an opaque `journal_forked` entry are also left out of the re-issued union and counted under `cannot_reissue`, because they could only follow a re-issued predecessor that never exists; this narrows N7's "union of facts from all branches" for such branches. The entry is sent only to
  peers that advertised `envelope.opaque.v1`; a peer that did not (any release before 2.3.0, 2.2.1 and older) is sent the known prefix only,
  keeps its link and receives no error, so a future-layout entry does not cross such a node and logs behind it
  do not reach nodes beyond it until it upgrades. An opaque entry over 384 KiB (`OPAQUE_MAX_BYTES`) is refused at
  ingest, with the entries before it stored and no source penalised, and stalls its log on that node (logged
  once). Design `docs/superpowers/runs/2026-10-18-peer-wire-compat-hardening/2026-10-18-peer-wire-compat-hardening-design.md`,
  sections 2 and 3.
- **Remote presence is advisory and lags.** A remote seat's shown presence is at most `UNREACHABLE_AFTER_MS`
  (180 s) old, can be wrong within that window, and is replaced by `unreachable since` (home node unreachable),
  `stale` (no snapshot within the window) or `clone_suspected` (two boots of the home node published within it)
  past it. Labels are cooperative peer text shown last-known, never identity; the peer version is a self-report
  for diagnostics only (N13). A snapshot's origin, boot and rev are unsigned link data, unlike journal facts
  (N2): any linked node can misdescribe another node's seats, or hold a too-high rev that hides that boot's
  later snapshots until the origin restarts. In-contract (A1, same user, cooperative); receivers take only
  origins they know, bound every field, and the data stays display-only. Design `docs/superpowers/specs/2026-10-27-node-status-and-seat-directory-design.md`.
- **A linked node answers remote resolution.** An `addr_resolved` is unsigned link data from the named node: it
  can name the wrong one of its seats, or claim no match. In-contract (A1, same user, cooperative): the answer is
  bounded, only a seat the asking node already holds as that node's seat (after replication) is used, and the
  command is then decided locally as for an exact seat ID (N14). A host label is the hostname captured at the
  node's genesis; a renamed machine keeps its old name until a new store (`peer list` shows `host=`). The answer
  also reveals panes that hold no seat (`no_seat` with its path and pane ID) and every candidate of an ambiguous
  name, more than `seat_status` shares; in-contract between this user's own nodes (A1). Design
  `docs/superpowers/specs/2026-10-27-remote-addresses-design.md`.
- **A harness launched for a peer on a herdr-core can start before its task exists.** This now applies only to a
  bare remote `launch`: its gate releases on the recorded creation, not on a Send (N15), so the agent may start idle
  with nothing to read. A remote handoff's gate waits for its staged Send (`peer_requests.handoff_message` and its
  message row, written in the target's staging transaction), so that agent always has its task. The same holds for a
  bare Herdr peer launch. The seat and a live terminal remain; `keep: false` retires the seat when the worker exits.
- **A plain launch onto a herdr-core starts idle, with no hook preflight.** The gate releases on the recorded
  creation, so the agent starts with nothing to read, as a Herdr launch does, and a missing hook shows only as a
  seat that never checks in. A launcher that dies between the creation and its record leaves a terminal whose shim
  is refused at the gate's deadline; `keep: false` finishes it and starts no harness.
- **Any linked node can launch agents here.** A node with a direct link and `peer.launch.v1` can make this node
  open a tab and start an agent in a workspace of this node's Herdr, with any registered harness, profile and
  argv and any existing directory as `cwd`: what `ssh <this node> herdr-threads launch` could do as the same
  user. In-contract (A1, SSH is the link boundary, cooperative): the request is decided here like a local
  launch (N15), holds and fences apply, the requesting seat is only a claim, and the launch is recorded as the
  peer node's (`peer_request:<node_uuid>`) and shown in `daemon.log`, `peer list` and the tab label. A
  requester's claimed seat can be wrong or stale; nothing here depends on it.
- **A cross-node handoff checks eligibility once, or not live at all.** The recipient's eligibility is read
  from its home node before the sender authors the handoff; the seat can become held, retired or unbound in
  between. When the home node cannot answer, an exact remote seat ID is checked only against this node's
  replicated view (it exists here as that node's nonretired seat; holds and bindings are not replicated), and
  the CLI says so. The task then
  waits on the recipient's node like any message to a seat in that state, and the sender's node reports the
  ACK overdue on its own clock (N5 accepted limit). For `--existing --seat X@M`
  only: a remote launch's `Launched` answer names a seat that the sender's node must hold as that node's seat
  (after replication) before the handoff is authored; a seat that never replicates leaves the handoff refused after
  the launch, which a retry of the same intent resumes at delivery, never relaunching. A remote launch handoff is
  one signed request and the target authors the message (N15 *Remote handoff*), so none of this applies to it.
- **A 2.x node holds a handoff message `failed` until it is replayed.** A remote handoff's `message.sent` is
  authored by the target's node for a pair whose sender seat lives elsewhere. A node that predates the embedded
  sender block applies it under `SeatHome(author)`, finds the origin is the recipient's node, and rejects it as
  `failed`; after it upgrades, `sync unapplied replay` applies it. Best effort; all other sync with older nodes is
  unchanged.
- **A target crash after the message transaction leaves the task with no agent; it is never resumed.** The staged
  facts stand, `settle_at_start` records the request `failed`, and the answer carries `staged`; the sender keeps
  its obligation and its overdue warning fires. Nothing relaunches automatically; a new command launches anew.
- **An unanswered remote handoff stops being re-sent after 6 days and is reported expired unconfirmed.** The
  requester's obligation (`OBLIGATION_TTL_MS`, 6 days) is strictly shorter than the target's 7-day duplicate guard,
  so a re-send never meets a forgotten id. Expiry writes a `daemon.log` line and a `peer list` line. A target
  offline throughout never launches the agent; a message that arrives later still applies.
- **A forgotten node is unknown until it links (N16).** While a tombstone stands, this node pulls nothing the
  forgotten node authors. When that node comes back only through relays (it links to other nodes but never to this
  one), what it sent this node's seats waits unpulled until it links here directly or the operator runs
  `peer unforget`. The island's facts already held stay held and applied, so a fact a kept node authors later
  against one of them applies as before.
- **Credential variables in an autostarted core.** A herdr-core whose environment was frozen when some process
  autostarted it, and which holds `ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN` or `OPENAI_API_KEY`, passes that
  variable to every launch in that core: the gate scrubs the adapter's config-root variables, not credentials,
  so the inherited credential reaches the harness and can override the launch's profile. A peer launch onto a
  core with no profile starts the harness in its default mode and sets no root. Start a core from a shell
  without these variables, or restart it, to avoid this.

## Decision record

### Launcher-supplied continuity key (2026-11-05, ht-ma6i.2)

A clone restarted by its launcher runs a fresh native session, so neither C1 by session id nor process continuity can
find its seat, and ordinary enrollment would split the role. The launcher already knows which clone this is, so a key it
reserved and presents is the evidence, recorded as `cooperative_continuity_key`. It is the same cooperative class as a
resumed session id; a key is never adversarial proof. One pure judge holds the outcome table so the three entry points
cannot drift. A conflict is durable and holds the pane against ordinary resolution so no new seat appears, but it binds
ordinary resolution only, because every other path already has evidence of its own. A refused claim records its conflict
after the rollback, in its own transaction. Conflicts on a pane with a resolved owner only alert: refusing them would
take a working seat's CLI away over someone else's inherited variable. Design and rejected alternatives:
`docs/superpowers/runs/2026-11-04-graph-clone-identity/2026-11-04-graph-clone-identity-design.md`, section 4.2.

### Reversible retirement (2026-11-05, ht-ma6i.3)

A service can place a clone back in service after its pane closed, and today that close is final. Decision: the seat
really retires and only the job is deferred, because a retired seat already reads correctly at about 80 sites and an
overlay or a new seat state would be 80 places to forget. Only the paths that write durable state during the window
compose the frozen fragment. Un-retire restores nothing, since a job that never ran released nothing. It is scoped to
key holders, because the key is the evidence that a service answers for the seat. Operator decisions stay final.

### Seat resurrect (2026-11-25, ht-eu3v)

A closed tab's keyless seat retired finally, so reopening the tab split the role and stranded its memberships.
Decision (the user's): every close goes reversible, a keyless one on two clocks, obligations expiring at 24 h so
senders are not kept waiting, the seat finalizing at 7 d so a next-morning undo works; resurrect reuses `seat rebind`
rather than a new verb, and graph gets a v4 service operation. Rejected: un-doing a final job after the fact (it
would un-write receipts senders already saw), a stored per-row clock (a replayed row would never finalize), expiry in
bounded quanta (a resurrect between quanta would split home from peers), and automatic resurrect by a resumed session
id (a follow-up). Design: `docs/superpowers/specs/2026-11-25-seat-resurrect-design.md`.

### Service restore of a restart-held seat (2026-11-26, ht-0f0r)

After a Herdr restart a fresh, non-resume agent start in a held pane waited for an operator `seat rebind`, while
herdr-graph knew which seat it had put in that pane. The user asked for frictionless restarts. Decision: `ResurrectSeat`
also takes the operator's rebind of an unresolved seat, for the seat's own saved pane only, held, on a Herdr host, after
the reconciliation pass and with no kept claim, so the restore never races a structural or cooperative path that would
decide the same seat; a resume that already won answers a distinct no-op. Rejected: any free pane (the restart case
needs only its own), a new verb or session level (the request shape is unchanged), and inferring the seat from the
pane. Design: `docs/superpowers/specs/2026-11-26-service-restore-held-seat-design.md`.

### Host session continuity after a cold Herdr restart (2026-11-27, ht-iygh)

After a cold Herdr restart every seat was unresolved (C2) and every open binding ended `seat_unresolved`; Herdr 0.9.5
re-ran each Codex as `codex resume <same session>` in its kept pane, and that TUI runs no hook until its first turn,
so the idle session never made its `same_session` claim and was never woken. Herdr's `agent.get` record for each such
pane reported the harness and that session. Decision (user, 2026-11-27): C1 *Host session continuity* trusts that
record when it names, in the seat's own saved pane, the harness and session of the binding the unresolve ended, with
every C1 guard, and opens that session's binding disconnected as a dormant wake target. This reverses the 2026-10-03
rejection of waking on Herdr's agent field (*Managed launch binding*) for that one shape; the accepted limit *Host
session continuity trusts Herdr's cached session* records the cost. Rejected: waiting for the session's first turn
(the reported symptom). Design:
`docs/superpowers/specs/2026-11-27-seat-restore-after-restart-design.md`.

### Pane continuity and per-target holds (2026-11-27, ht-iygh D2, D3)

A fresh `claude` started in its seat's own restored pane was refused check-in (`target has unresolved seat mapping`)
and needed a user-typed operator rebind after every cold Herdr restart, while one unresolved seat held every pane of
the server. Decision (user, 2026-11-27, framed as the no-restart behaviour: a new session in a pane joins that pane's
seat): C1 *Pane continuity* gives a fresh top-level claim the one unresolved seat saved at its pane when no live
session of that seat is known, and C2 holds only the saved targets of unresolved seats once the pass has run. Kept
guards: no resolved owner, no kept claim, a unique saved seat, the pass of the current recovery epoch; keyed seats stay
their service's. Rejected: a harness-equality guard (the reported case was a Claude in a pane last run by Codex) and a
recency bound (a daemon restart moves the recovery epoch). Accepted limits *Pane continuity attributes a restored
pane's seat to a new session* and *Restore hold covers saved targets only*. Design:
`docs/superpowers/specs/2026-11-27-seat-restore-after-restart-design.md`.

### Process continuity across a Herdr live handoff (2026-10-31, ht-hsyg)

A live handoff gives every pane a new terminal id under a new server process, so C2 unresolved every seat and idle
agents could not be woken until their next turn. Herdr exposes no handoff lineage and no stable terminal identity,
and none was requested upstream. The harness session id alone gives only the hook path C1 already had: the daemon
cannot observe it without the agent's claim. The kernel can: the agent process and the pane's shell survive the
handoff, Herdr still reports the shell's pid, and session plus controlling terminal tie the process to that pane's
terminal. That is structural evidence of the same kind as a terminal id, decided per seat with every C1 guard,
applied after the reconciliation pass rather than inside it (the invalidation path is unchanged). Design and the
rejected alternatives (Herdr lineage, the successor's `--handoff-import` argv token) are in the bead ht-hsyg.

Extended 2026-11-05 (ht-ma6i.1): that path needs a binding's own process, so a bare pane, an exited agent and a launch that
never checked in stayed unresolved, and a service's pre-agent clone had no way back. The pane's shell is the same kind of
evidence, so *Shell continuity* judges it, and records a fingerprint once per terminal to judge it against. A fingerprint
is the only way to tell a surviving shell from a new one that Herdr reports at the same pane after a cold restart. Rejected:
a Herdr read per seat per pass (ht-kaw9: a stalled host read multiplied by seat count) and columns on `seats`, whose writes
are replicated-state-guarded (the fingerprint is local evidence). It is a store decision of its own, not a
`ContinuityEvidence` variant, because it opens no binding.

### Cross-node sync trust model (2026-10-14, ht-5fr)

Signatures and origin authority are consistency guards, not adversarial verification: every node runs as the same
user for the same person, so a node that holds a key is trusted as that node (N1, N4). The guards exist to make
every node reach the same verdict on the same facts and to catch buggy or version-skewed nodes deterministically,
which is why they read only replicated identity and never a receiver's local view (N3). Rationale and rejected
alternatives: the root spec (`docs/superpowers/runs/2026-10-14-cross-node-sync/2026-10-14-cross-node-sync-design.md`,
section 12) and its roast reports `2026-10-14-cross-node-sync-roast-design-1.md` and `-2.md` in the same directory.

### Wrapper compatibility and foreground execution (2026-10-06)

A user's `codex` alias resolves to a wrapper that rejects native `--no-daemon`. Removing
automatic injection preserves that wrapper's argument contract. The isolated native Codex
0.160.1 probe shows that model-selected Bash execution and lifecycle hooks both inherit the
app-server environment; overriding tool environment alone does not fix hooks. User decision:
rely on user-managed foreground settings, inspect and explain them during installation, and
offer optional per-harness launch arguments through environment variables. No additional
wrapper or heuristic TUI-to-seat association is introduced. Setup never writes these
foreground settings. The retained measurements and source limits are in
`docs/compatibility/wrapper-seat-detection.md`.

### Codex pane environment (2026-10-12)

Codex source at rust-v0.162.1 (historical evidence, never a version gate) shows the TUI does
not select or auto-start the implicit shared app-server daemon while `CODEX_EXEC_SERVER_URL`
is set: `codex-rs/tui/src/daemon_startup.rs` `exclusion()` reads it as presence (an empty value
counts), `startup_orchestration.rs` then skips the default daemon socket and auto-start, and
`lib.rs` `app_server_target_for_launch` reuses a local daemon only while it is unset. The exec
server treats an empty value as the local environment (`exec-server/src/environment_provider.rs`;
only `none` disables it). Exporting it empty in every Herdr pane keeps Codex in its pane
whatever wrapper starts it, including wrappers that reject `--no-daemon`. User decision:
`setup codex` may add a `HERDR_ENV`-guarded block to the shell startup files, with consent
only, owned, recorded, backed up and reversible like other setup edits; the installer only
advises. This supersedes "Setup never writes these foreground settings" above for this one
variable; Claude's foreground settings are still never written. Seat attribution, binding
checks, provenance and receipt authority are unchanged: a configured block is advisory, not
execution proof (other shells, wrappers that reset the environment and non-Herdr starts are
not covered).

### F6: restored-pane creation versus repair reservation (resolved 2026-10-01)

Roast 1 left open whether a restored pane may get a fresh seat before the operator repairs the old one. The
dissent mattered most under the adversarial model; under this policy the risk is a stranded or misattributed
seat, never a compromise. Decision: keep restore holds (C2, already implemented), make them lift when nothing
is left to repair, add cooperative continuity so a resumed session reattaches itself (C1), and resolve
collisions only by explicit abandonment (C3). Rejected: optimistic allocation with merge (merges are the
misattribution this policy exists to prevent); narrowing holds by address or terminal hints (unreliable across
an incarnation, so either F6 again or the same holds); no reservation (loses obligations on every Herdr
restart).

### Thread summaries and deadline extension (2026-10-02)

Summaries are agent-produced, daemon-validated data under `derived_summary`; priority comes from recorded
claims (`author_role`, `relays_user`), not from the text. Catch-up extends effective deadlines once on the
first entry or an entry after a ready or superseded row, and otherwise only on stored progress (A6; re-entry
after a stall grants nothing until a block is stored, ht-hqg). The A4 poke rule (soft-deadline pokes) is defined with its behaviour above.

### Managed launch binding (2026-10-03, ht-5n6)

Codex 0.159.3's TUI runs SessionStart hooks only at the first turn, so an agent launched without an initial
prompt never checked in, its seat had no open binding, and the lost-prompt idle-recovery wake (which requires
one, A4 *Wake*) never fired. Decision (user, 2026-10-03): `launch` reports its host-correlated startup and the
daemon opens an unregistered `managed_launch` binding (A3) on a seat with no open binding (ht-54r.4: now beside
any bindings the seat holds, with the started process's fingerprint); it carries the
harness the wake recheck compares and nothing a caller can claim. Rejected: waking a resolved but unbound
seat whose pane Herdr reports as an idle agent (Herdr's agent field may only suggest, C1/C5); documenting
lost-prompt recovery as unsupported on Codex 0.159.3 and later. Amended 2026-11-27 (ht-iygh D1, the user's decision):
after a cold Herdr restart, Herdr's agent kind and session in an unresolved seat's saved pane, equal to the binding
the unresolve ended, restore and wake the seat (*Host session continuity after a cold Herdr restart*).

### Mod delivery is the receipt (2026-10-09, ht-j16)

The 2026-10 direction forbids blanket read or delivery auto-ACK. In this run the user approved an exception for
the bundled Claude mod: "we already judged delivery is the receipt". Precedent: `cooperative_inbox_display`. The
claim is "the full body entered the model's context through the mod", not proof of reading; the mod never
acks a truncated item; its receipt settles only through the agent's explicit `ack` (the truncation marker names
`body`, which is read-only, then `ack`) or a text `inbox` that displays it in full. Rejected: reusing `cooperative_inbox_display` (a different
action); an explicit agent ACK after mod delivery (keeps the tool-call overhead the goal removes); delivering
only the marker.

### Hermes global enrollment through its hooks (2026-10-09, ht-4ne)

Decision: enrollment splits from check-in. A witnessed Hermes CLI `on_session_start` enrolls the pane
(ordinary guarded resolver, daemon ensured, no check-in, empty output); the first qualified turn checks in.
The witness is the platform (`cli`) and the adapter declares an `EnrollmentPolicy`; a qualified CLI turn in
an `Unowned` pane enrolls as a fallback on the existing turn path (a dropped start callback or a cold daemon
recovers on a later turn). No new provenance value: the check-in stays `cooperative_top_level`. Rejected:
`pre_llm_call`-only enrollment; `on_session_start`-only enrollment; Herdr `pane.agent_session` as trigger or
witness; treating an empty platform as top-level; waiting for the agy generic witness; a full lifecycle
check-in at `on_session_start`; an `if harness == hermes` branch in `hook.rs`; a bridge-side foreground lock
for side agents.

### Residual trust-edge findings (bucket B5)

| Finding | Disposition | Invariant |
|---|---|---|
| F6 restore holds | guards + docs | C1, C2, C3 |
| P10 occupancy never EmptyShell | remove dead paths with the verification-layer removal | C5 |
| W5-1 decision fence on raw rows | removed with native permits | A2 |
| W5-2 `stage_recipient` unpinned | add the missing generation-change test | C4 |
| W6-C3 `codex resume` launch uncaptured | refuse until captured | Accepted limits |
| P35 request crosses daemon boot | expected boot in the request envelope | A2 |
| O1 unavailable after daemon restart | carry binding forward on structural reconfirm | C4 |
| ht-yms Herdr timeout ended every binding | unavailability freezes state, writes no invalidation | C4 |
| Wave 18 `ht human me init` as `operator_human` | env-marker and Herdr-agent refusal | A3, A4 |
| Wave 18 `ht human me init` replaces agent binding | daemon refuses agent-to-human without `--operator` | A4 |
| Wave 30 shared client directories | accepted, documented | A1, Accepted limits |
| `allocator.lock` without `O_NOFOLLOW` | open without following symlinks | Accepted limits |
| Wave 28 second agent via name retry | launch refuses while bound agent is live | A4 |
| W9-2 wake ignores harness | compare bound harness with pane agent | A4 |
| ht-5n6 Codex launched without a prompt never checks in, so no lost-prompt wake | `managed_launch` binding after a correlated launch | A3, A4, A5, Accepted limits |
| W6-R2 "mark it self" wording | "when run in this pane" | A1 |
| Waves 29/19 identifier sizes | accepted; fix the 104-bit comment (it is 112) | Accepted limits |

### Message delivery priority (2026-10-13, ht-yha)

User decisions D1-D11 of
`docs/superpowers/runs/2026-10-13-message-priority-delivery/2026-10-13-message-priority-delivery-design.md`.
Two of them bear on this policy:

- **D7 pair auto-join.** A 1:1 pair is a reserved two-seat channel, so its creation joins both seats with no
  invitation; the consent an invitation would collect is given by pair creation itself (A5 "Automatic pair
  reservation", always-on in `PROTOCOL_VERSION = 10`). It also fixes the mismatch between the docs, which described pairs as
  automatic, and the behaviour, where the peer had to `accept`.
- **Per-session views exist only while connected** (ht-yha.44, ht-yha.54, ht-yha.57; user decision at
  ht-yha.57). Every disconnect, process exit included, drops the binding's view and its next connected
  transition re-seeds it, so a disconnected session costs only its cursors and display marks. The accepted cost
  is that a stale process calling on a disconnected binding sees no delivery rows until a lifecycle check-in
  reconnects it (Accepted limits).

## Bootstrap creation attempts and administrative recovery (2026-10-08)

A bootstrap freezes the original agent claim, scope, namespace and payload. Its
canonical first attempt exists at Begin. Only the transaction first reserving a
prepared attempt issues submission authorization; status, restart and lost-reply
replay never issue another authorization. A fresh pre-submit decision checks the
original A2 claim, exact attempt and reservation administrative revision. A
transport-proven `NotSubmitted` closes that attempt and allocates a distinct next
attempt. A recorded unknown cannot later be reclassified as transport zero submission.
Unknown creation remains fenced; delayed older creation cannot replace
an inspected noncreation decision or a later attempt.

The public administrative grammar is immediate `human handoff recover REF --attempt N`
with exactly one `--created-pane EXACT_PANE`, `--not-created`, or `--cancel --reason TEXT`.
Pinned routing and output flags follow immediate `human`; a root `--operator` form
cannot substitute for this namespace. Recovery accepts bootstrap references only.
The separate local recovery intent has operator UID scope and retains the original
bootstrap reference, agent identity and exact inspected attempt as immutable data.
Its nested original caller claim is a reference, never the operator decision's caller.
The same effective UID must retry it. Original actor classification runs before
completed presentation or cleanup; root agent retry refuses an operator decision.
Public recovery execution remains inert until the production canonical guards are integrated.

Administrative recovery is recorded separately as `operator:local-user:<uid>`,
using the authenticated local-account peer UID. The decision freezes an explicit
attempt number and the complete assertion payload. Exact replay presents that
historical decision even after later attempts; stale undecided attempts and
contradictory assertions refuse. Each attempt retains at most one creation or
noncreation recovery decision and one subsequent cancellation decision. Cancelling
a confirmed creation retains its earlier decision for historical presentation.
Recovery never rewrites original actor claims,
produces receipts, proves occupancy or reports successful launch. Created-pane
assertions need fresh coherent canonical structural evidence and the ordinary
restore/hold/ownership guards; they do not move or allocate a seat. The retained
`structural_reference` is historical operator-assertion correlation, not fresh
admission or authority. A deciding daemon read has its own unchanged call ID and
must supply full workspace/tab/pane/terminal/process incarnation and genuine
endpoint witness from that same response, published through the canonical lane.
Fresh creation recovery compares the complete witness to the assertion and checks
the admission's lifecycle revision plus exactly one publication for both owned
and unowned targets. Exact saved decisions replay before any fresh host read.
Full witness equality is deliberately conservative: socket metadata changes or
an auxiliary socket for the same server may prevent fresh recovery even when
process identity remains unchanged. Metadata does not prove creation, occupancy
or caller authority, and refusal never repairs or rewrites a frozen witness. The normal
operation lock continuously excludes a known in-flight invocation from fresh
canonical inspection through immutable assertion publication and deciding dispatch.
The frozen recovery request retains a versioned digest of the actual canonical
attempt state, creation, attachment and latest recovery sampled under that lock.
Saved retry never refreshes this inspection. After exact committed historical replay,
the deciding transaction requires the retained binding to match its canonical view;
missing old bindings and changed undecided snapshots conservatively refuse.
New-client fresh recovery and every operator retry require the concrete inspected-
recovery capability before publication or deciding dispatch, even for old unbound
plans. Exact old committed requests keep their absent-field bytes, keys and results.
Older clients may fail closed on new guarded recovery results, including results
nested in bootstrap status; an inspection-aware client is required to present these
new records. Guards are never stripped to fabricate older-client compatibility. No heuristic PID or topology
snapshot proves quiescence, and recovery never kills an unowned process.

A V3 automatic bootstrap (plan version 3, guaranteed by `PROTOCOL_VERSION = 10`) freezes a
placement and records its creation as a `CreatedTarget` instead of a Herdr tab. Its
namespace endpoint is the target core's socket, so a caller in a Herdr pane or a named
seat may hand off into a core and its claim host need not equal that endpoint; its
child carries the version-3 marker an older daemon refuses at decode, so no partial row
is written. The creation witness is the core id plus the serving process, and the
deciding read takes the terminal on that same peer (`terminal.get` pinned to the
`hello`'s witness); a changed core or peer is a stale observation, never a match. The
launch argv of a V3 plan is frozen at creation and the retained report must equal it.
`--created-pane tN` on a V3 plan records the operator's assertion against one fresh
`terminal.get` pinned to the core's current peer, and the recorded creation carries
that witness. An `ht.bootstrap` label never reclassifies an unknown creation.
Accepted limit: the gate shim exits after its 10 s authorization wait, so a recovery
later than that finds no terminal and resolves through `--not-created` or `--cancel`.

Herdr offers correlation rather than creation idempotency. The product therefore
sacrifices automatic progress after an uncertain submission. An operator's
mistaken inspected noncreation or quiescence assertion can permit duplicate
topology. That assertion is retained honestly as an administrative claim, never
as transport proof of zero submission. Created topology is never automatically
closed by product cleanup.

Bootstrap cancellation is an absorbing administrative tombstone, not successful
completion. A nonblank reason of at most 4096 UTF-8 bytes and inspected quiescence
are retained with the original identity, attempt, evidence and exact attachment.
Its deciding transaction must prove that no exact downstream legacy child fence
or live local-journal hint exists. Cancellation retains messages, invitations,
membership, receipts and topology; it releases only the bootstrap's protection.
An already completed bootstrap cannot be cancelled or reactivated. A live legacy
child remains protected indefinitely, including after pane loss or seat
retirement; bootstrap cancellation cannot release that child fence. Broader
legacy-child cancellation is outside this feature.

The additive `RecordBootstrapNotSubmitted` boundary reports only the actual
typed transport's zero-byte branch. It uses its own frozen deterministic attempt
key, distinct from creation evidence; the daemon rechecks the original A2 claim
and canonical namespace before closing that attempt. This is a cooperative
original-caller transport-outcome claim under the frozen `cooperative_top_level`
attribution, not independent daemon attestation of a host write, an operator
inspection or receipt provenance. An incorrect producer claim can permit
duplicate topology. Error classes, response loss and unknown submission never
stand in for this claim. Public dispatch remains inert until the actual typed
transport producer is integrated with all canonical guards.

Receipt warning origins retain the canonical immutable message author interpretation:
`author_kind='native'` or historical NULL kind with a canonical same-instance actor seat
and no service author identifies the native origin. NULL kind without an actor seat,
built-in/service authors, labels and unrelated sparse overlay rows establish no origin.
This applies to exact receipt marker triggers and bounded historical projection; stored
message history is never rewritten to manufacture provenance.

Launch setup status failures/unavailable observations are diagnostic and establish no
owned-hook claim. They do not veto an independently validated native launch. The
selected binary, native API/profile inputs and fingerprints of configuration actually
used remain mandatory; incomplete structural observations still refuse submission.


herdr-core (hc) launch (H3). `terminal.run` creates the terminal with `no_notify`, `outlive_parent`, `no_parent` (only when it has no `parent`),
`keep: false`, no `caller`, no hc `name` and no `first_message`. The `ht.bootstrap` label it writes
(`herdr.space`/`herdr.tab` for a new tab, `ht.label` always) is a recovery hint only: it never classifies an
outcome and never reclassifies a recorded unknown. A JSON-RPC error other than `spawn_failed` is the only
transport-proven `NotSubmitted`; `spawn_failed`, a timeout, a disconnect or an undecodable reply stays
`OutcomeUnknown`. The created target's witness is the `(core id, peer)` the pre-run `hello` showed, and the run is
pinned to that peer.

The gate shim (`internal launch-gate`) is decided before the CLI's caller checks (ht-kqrt.239): it never runs the two-family
guard and a leaked invalid seat name does not refuse it; it reads only the terminal variables (`launch_gate::terminal_env`).

The launch gate's decision (H3d2, `LAUNCH_GATE_V1`, `Command::AuthorizeLaunchGate`) is the daemon's alone (A2). The shim
sends `<compound>:<attempt>`, the core id and its `tN`; the daemon reads the canonical view of that bootstrap (never
a label, never a path the client names) and authorizes only when the attempt is the current one, the recorded
creation's witness is that core and `tN`, a fresh same-response `terminal.get` through an attached host session
shows that terminal on that core and serving process, and the bootstrap Send is already published. The Send is staged
before the reply, so a harness never runs before its first message exists (C4: the recipient's receipt keeps its
honest availability and deadline). One exception, a bare peer-requested launch onto a herdr-core (N15): there is no bootstrap here and no local Send, because that request carries no task. A peer-requested handoff is not that case: its row releases only on its staged Send (`peer_requests.handoff_message` and its message row, written in the staging transaction), never on a recorded creation alone. A bare peer launch's gate reads a gate-only record on the `peer_requests` row (attempt and `CreatedTarget`, behind the same view), and a recorded creation, written in one update with the launcher's seat, releases it, so that harness can start before its first message exists, as a Herdr peer launch does (Accepted limits). A local handoff into a herdr-core always needs its staged Send; a peer row without a staged handoff message never stands in for it. A second exception, a plain local `launch --new-tab` or `--new-terminal` onto a herdr-core: `launch` has no first message by design, as on Herdr. Its gate reads a gate-only record of its own (`local_launch_gates`, behind the same view, never a `peer_requests` row): the CLI opens it before the terminal exists, and after the creation the daemon allocates the seat for that `(core, tN)`, writes the `managed_launch` binding on the shim's process, and records the `CreatedTarget` with the seat in one update, which releases the gate. The decision stays the daemon's alone: the client names only a record id and a creation, and the witness comparison and the same-response `terminal.get` decide. A handoff always keeps its staged Send: a bootstrap's compound is read first, and a gate-only record never stands in for it. The wait polls the view with one short read per poll, holding no store turn and no
writer lane, and is bounded by the request's `timeout_ms` (at most 30 s) and the call budget; the daemon's request bound for it is that wait plus 1 s (a plain `launch`'s `Record`, which allocates the seat, gets its 6 s seat budget plus 1 s), never the ordinary 5 s, so the typed answer is written before the shim's own call gives up, and the seat allocation ends with the request's budget and cancellation; a mismatch, a stale or
unknown bootstrap, a cancelled bootstrap or the deadline is a refusal and the shim exits without `exec`. A refusal
authorizes nothing and records nothing. `handoff --new-tab --space`, `--new-terminal` and a plain-shell handoff
(core found by `HcDiscovery`, which only says `hello`; `hc` is never run) take the automatic V3 path only: `--thread`
and `--new-thread` into a herdr-core target are refused before any creation, and an in-place launch into `tN` is
refused by the host's `native_launch_capability() == Unsupported`.
The gate runs the harness under the launching caller's config root, frozen in a handoff's plan; the adapter's root variables are scrubbed, so an autostarted core's root never wins. A peer plan carries no root: the harness runs on the peer user's default root.

Launch closure is the terminal's finality (H3-launch-final). The gate shim `exec`s the harness as the terminal's root, and
every launch is `keep: false`, so the harness exiting finishes the terminal for good and the D10 row "`finished`, `keep`
false, any reason" retires the launched seat through the pane-close fence. This is the core's own final record, not an
inference from the agent's exit: no launched seat is left unresolved or waiting for a restart. A harness that is not the
terminal's root (a shell-rooted terminal) still ends only its binding.

## Bounded invitation presentation (2026-10-11)

Invitation presentation is cooperative FULL OFFER evidence after complete stdout
write and flush, for both fixed Hook and Watch consumers. It is neither invitation
acceptance nor a message receipt ACK, transcript proof, or model uptake. A7's
accepted downstream silent-loss limit still applies. A crash after flush but before
canonical confirmation can physically replay the same logical allocation.

V2 admission resolves the claim to its own canonical binding under A2: open,
connected, top-level, matching the adapter/harness and current mapping, with no
recovery hold. Enrollment provenance is recorded honestly and is not a
`cooperative_top_level`-only gate. A canonical subagent binding is refused even
when its incoming claim looks top-level. Watch Pull/Confirm requires the exact
connected Live channel owner and never reconnects or enrolls a binding. Hook uses
the same canonical plain-call reconnect decision as ordinary hook delivery:
only the existing allowed process-exit/migration case with its fingerprint can
reconnect; superseded/end-event bindings stay disconnected. V2 selects the bounded
presentation view before and after that decision, not an ordinary digest walk.
The resolved binding_id passed between service and store is a hint that the store
rechecks, never caller authority. A per-seat permit may serialize decisions;
it cannot select a sibling binding or share/replace its durable state.

Canonical progress/outbox rows belong to a resolved `binding_id` and one of two
fixed consumers, Hook or Watch: at most two durable consumer rows per used binding,
not per seat. Item bookkeeping is bounded by retained canonical invitation/binding
pairs times two consumers, plus explicit removed-item cleanup debt. The private
relevance proof is likewise binding/consumer-owned. Binding history can multiply
these private rows; there is no seat-count bound or global durable-row cap.
Stale generation/execution state resets lazily for that binding when visited;
another binding's turn never resets it. Seat invitations and receipt obligations
remain shared, while presentation tokens, cursors, carry, controls and notices
belong to the addressed binding.
Continued passive calls drain finite cleanup debt; no cleanup progress is promised
without calls. Context changes coalesce per retained thread: eventual latest context
requires that thread and relevant render shape to become quiescent; every transient
revision is not promised. This does not alter invitation/receipt deadline guarantees.

Migration 44 (the former unlanded migration 40) constructs exact ordinal-seek
indexes over the existing canonical pending-invitation projection. Its index startup cost scales with indexed pending
rows; it seeds no new projection and rewrites no invitation history. The invitation
command epoch uses byte-preserving ADD COLUMN with DEFAULT0 and no added CHECK.
On the actual released STRICT invitation relation, linked SQLite invokes named-table
quick_check: one-time read validation covers retained invitation rows/types/existing
CHECK expressions and invitation index pages/bytes, plus catalog/schema work.
No constant-time, no-row-read or all-retained-table startup guarantee is claimed.
The earlier outer-VM-only metadata/no-row-validation inference is superseded.
Deadline processing resumes after healthy migration without deadline resets.
Canonical readers/writers reject negative epochs and checked increments reject
exhaustion atomically. New presentation tables enforce their bounded-state constraints.

Private ordinary presentation partial state preserves the inherited 8 KiB body
limit. Only the current cursor's one incomplete message may be retained; checked
readers and writers reject multiple entries, invalid message identities, or a
partial at or above 8192 raw bytes. Its JSON bound is 49415 bytes: at most six
serialized bytes per raw body byte, twice the128 ASCII-graphic identity bytes,
and seven object/key/value framing bytes. This private persistence bound does
not enlarge ordinary display, invitation outbox, final frame, or receipt ACK
semantics. Corrupt or genuinely oversized records are refused.


Private capable-delivery ordinary carry stores at most32 structured <=8KiB presentation bodies with one <=8-argument/4096-byte frozen marker prefix. Its serialized cap is155731 bytes:65536 fetched-page bytes +49146 escaped previous-partial bytes +32*512 metadata +24601 prefix +64 framing. This does not increase model output, canonical body or RPC limits. Marker reconstruction uses only the exact producer-generated suffix and frozen prefix; it is not receipt or identity authority. Checked loads refuse malformed or out-of-contract private records.


Ordinary and Lazy publication observation uses a fixed per-binding/fixed-consumer
cursor over immutable instance publication order. Each admitted pull or passive
refresh inspects at most100 manifests before recipient filtering, with at most200
keyed probes and three publication range/head seeks. Each visited manifest first
probes its exact message key, checking instance, thread, decision sequence and
ordinary kind while reading immutable delivery mode. A matching message then
uses one mode-selected recipient point probe by preparation/seat: ordinary reads
prepared_recipients and matches thread, while Lazy reads lazy_recipients and
matches message and thread. The canonical manifest supplies the ordinary
recipient's message association; that recipient relation has no message-id column.
No effective-receipt read, audience fanout or materialization occurs in this scan.
This adds100 source visits:
refresh visits at most160, fresh pull433, plus separately declared indexed probes.
No publication audience fanout, global output version or native wake is added.
Initial/rebound consumers may traverse all retained instance publications before
reaching addressed content. A stable prefix of M rows needs at most ceil(M/100)+2
successful maintenance quanta; with continuing arrivals, finite predecessor count
P gives conservative P+2 quanta, followed by existing ordinary output traversal.
There is no progress guarantee during perpetual admission/storage failure.
Migration 45 (the former unlanded migration 41) adds four checked default-zero
private scalar columns; its one-time SQLite validation may inspect each existing
consumer row per added CHECK (up to 4C row inspections, where C is at most two
consumer rows per used binding). It does not seed message history/projections or
reset deadlines. Development stores already stamped with the earlier redesign's
migration numbers are not claimed to rerun or reinterpret this refinement.
Existing 155731-byte raw carry, 8KiB ordinary body and final64KiB/RPC bounds
remain unchanged.

Direct-invitation Lazy reader eligibility adds three exact indexed relation probes per evaluation:
pair, seat and current invitation, reusing the membership point. It does not seek invitation events in
the presentation predicate. Lazy due/replay costs at most 14 probes; ordinary remains the maximum 18,
so due 1803 and carry 579 caps remain unchanged. Known-offer reconciliation reuses the canonical
message mode/thread/sequence/decision point already read in the same snapshot and removes its duplicate
message join: first point 1 plus eligibility 9 is at most 10 per key, retaining 256 visits and 2560 probes.
Exact recipient, manifest message/thread/instance/publication and binding-seat checks remain required;
client scalars or an uncounted second message lookup cannot substitute for that canonical row.
Fresh/private Lazy scope checks, including continued-body scope checks, charge three additional probes
per physically visited candidate, at most 300 across the existing 100-candidate envelope; rejected
candidates count before filtering. These costs are separate from the unchanged publication-observation
scan above. Production SQL and actual query plans must establish the exact-key accounting.

Direct acceptance additionally makes N reader-invalidation helper calls within its existing fanout over N open bindings;
at most 4N indexed relation reads (binding, seat and two consumer points) and 2N exact private
updates, besides cursor writes. This is fixed work per binding, not constant work for acceptance, and
is outside presentation caps. Each required cursorless event floor uses only three fixed key points.
The inherited public Lazy readers may filter many physical rows before LIMIT, seat unread may examine
multiple connected bindings, and the display walk may cross arbitrarily many nonreceivable messages.
The episode floor reduces old-history work without making these paths globally bounded; the private
100-candidate presentation bound is not an end-to-end public-read or completion-mutation guarantee.

A fresh explicit Watch presentation confirmation may record local channel health
only for an applicable acknowledged Attention and the exact currently Live
seat/binding_id/generation/native-session/lease owner, checked and written under the same
registry entry lock. Hook, passive/clear, replay, AlreadyConfirmed and refused
confirmations do not record or reset that evidence. This timestamp is the
existing receipt-publication cutoff, not a new stall countdown or receipt ACK.
The allocator's single-control-per-page invariant makes fresh confirmation
sufficient to distinguish that first application. Canonical confirmation and
local registry bookkeeping are not durably atomic: a process crash between them
may omit health evidence; reconnect/normal operator recovery remains necessary.

Capable presentation relevance uses the union of canonical direct associations
and prepared representations, including coexistence at the same warning id.
Positive witnesses use exact current local condition/association authority;
unrelated canonical mutations must not delay a still-applicable positive witness.
The global mutation fence is negative-proof invalidation only. Continued unrelated
writes may keep absence Unknown and delay a clear; they are never recipient output
or native-wake authority. One bounded advance serves every successful pull/replay;
explicit confirmation performs no discovery, fallback or revalidation walk.
Future condition/sweep writers and repairs must preserve the exact successor
interval chain and invalidate its canonical fence; repairing that chain is not
an invitation to infer continuity from presentation history or local hints.

Presentation has one current row per binding and fixed Hook/Watch consumer. Its
outbox contains bounded current nonordinary descriptors, not episode history or
ordinary-message ACK authority. Topic changes coalesce to eventual latest context
after updates quiesce; every transient topic revision is not promised. Removal,
binding changes and output completion use the canonical row/frontier rules.
An output offer is cooperative physical emission after successful writer flush,
not evidence that a model read it, accepted an invitation or acknowledged a
receipt. Exact captured control stamps and bounded applicable acknowledged subsets
fence local seen/probation updates; stale, foreign, unknown or refused confirmation
never supplies those effects. Partial retirement preserves original descriptor
slots until that token's work is complete. Confirmation checks the exact binding,
consumer, token and captured control masks; a sibling's token is foreign even at
the same seat and mapping generation. Physical presentation confirmation never
ACKs a message or advances a binding's read cursor. A sibling binding's ACK cannot
discard this binding's outbox or still-unread ordinary carry/offers: settled mail
remains eligible in this binding's own stream, passively, under A8. A sibling's
settlement alone is not evidence that this binding read it; exact canonical
addressing, publication and binding-reader checks still decide eligibility.

A pending Hook outbox retains its originally registered codec selection across
new local System/User preferences. A genuinely removed or drifted codec refuses
boundedly before allocation/retirement; binding/operator repair may be needed.
Client hints never select authority or override the immutable canonical token,
binding, render identity and boot admission. Frame sizing includes the actual
registered native codec or Watch JSON-line bytes; the final RPC wrapper reserve
is separate from the 64KiB presentation bound.


Capable ordinary delivery parks its existing cursor, carry, partial body and
captured scan signals byte-for-byte when the 256-offer ledger is full. Due known
IDs then use exact canonical keys instead of the normal ordinary source: at most
100 attempts and 32 hydrated candidates per call, charged separately as at most
1803 keyed relation probes and 100 indexed single-row availability seeks. The
probe allowance is three setup probes plus 100 attempts at at most 18 probes:
settled-but-unread ordinary eligibility needs five binding-reader probes beyond
the prior 13-probe pending-receipt path. Pending ordinary and Lazy branches remain
bounded by 13 and 14 probes per attempt respectively. This explicitly supersedes
the former 1303-probe allowance; attempts, hydration and seek counts do not grow.
Reconciliation separately inspects at most 256 known keys with at most 10 indexed
probes each: 2560 probes, explicitly replacing the former 1280-probe allowance.
The additional binding-reader checks keep a sibling's seat-level ACK from
reclaiming this binding's still-unread offer. Physical discovery433,
32 blocks/65536 encoded output bytes, sizing352, carry155731 and partial49415
bounds do not grow. Canonical pending/addressed/publication checks still decide
eligibility, including this binding's settled-but-unread stream; a missing key
cannot authorize settlement or an offer-history reset. Physical candidate seeks
are bounded before canonical filtering, so rejected rows still consume work.

Ordinary carry has its own exact-key revalidation allowance: at most 32 retained
items, 579 keyed probes (3 setup + 32×18), 32 availability seeks and 32 body
hydrations. These are separate carry counters, not work hidden inside the
1803-probe due/replay allowance. A carry quantum performs no normal ordinary-page
walk. Carry revalidation, logical due, owner replay and a normal ordinary-page
walk are mutually exclusive ordinary-source modes; their allowances cannot be
combined to enlarge one mode. Reconciliation and independent bounded passive or
control work retain their separately declared accounting. These finite allowances
add no time-budget extension, weaken no cancellation or exact-owner fence, and
install no progress after refusal or transaction rollback.

A private normal ordinary-page continuation may classify its one captured
Unread body against the exact binding's display cursor and canonical receipt.
This separately charges at most 15 keyed probes (five captured-recipient/read
relations plus ten conservative effective-receipt probes) in
`ordinary_continuation_key_probes`; existing setup and body hydration remain
separate. Retirement consumes one of the existing 100 normal candidate visits,
with no additional source walk, due/replay or carry work. Only positively
Acknowledged, RecipientRetired or NotRequired receipt authority plus this
binding's completed cursor may retire that exact captured body. Pending remains
eligible; missing, mismatched or invalid authority refuses. Captured bounds,
binding fence and exact partial-byte/skip bookkeeping remain checked, and a
refusal rolls the private update back. Public inbox cursor validation is
unchanged; no cursor reset or receipt ACK is implied.

Finite failed-key traversal uses two process-local negative caches (Hook and
Watch) per retained ledger binding, each at most256 ID/full-offer-stamp pairs,
scoped to binding_id, execution, ordinary signal, passive publication generation
and render key. They share the ledger's at-most4096-binding LRU lifetime, with
at most256 logical offers per binding. Payload per consumer is
bounded by256*(128 ID bytes + two i64 timestamps + u8 count + bool truncated),
plus a <=128-byte execution and fixed scope; bounded tree/allocator overhead is
additional. Successful updates must match the binding_id, ledger incarnation,
generation and exact current offer stamps. Cache hints never ACK, accept,
complete lazy display or change offer history, and rollback/refusal installs no
progress. A different binding, generation rotation, ledger recreation or changed
scope invalidates the relevant hints; resuming the same binding alone does not
replace it or reset its offered set. Ordinary continuation uses remaining capacity:
a completed normal pass at positive capacity is quiet even with missing due
hints; at zero capacity only unattempted due keys sustain ordinary continuation.
Independent passive/control/outbox work retains its own continuation.

Accepted render limit: a due ID whose inherited ordinary truncation still cannot
fit a standalone output is deferred at its unchanged full offer stamp and current
render/canonical scope, without a logical offer or delivery evidence. A declared
scope change retries it. Topic-only shortening is not guaranteed to retry until
such a scope change occurs. This adds no wake timer, delivery guarantee, larger
output limit or receipt authority.

Accepted normal render limit: at positive post-reconciliation logical capacity,
a canonically validated normal candidate whose unchanged inherited rendering
actually exceeds the standalone encoded-output bound on an empty page may be
deferred for that finite captured normal pass, including a previously unoffered
ID. An exhausted sizing allowance, nonempty-page failure, invalid authority,
malformed item or unavailable/drifted codec does not establish this size failure.
Deferral advances only existing bounded private traversal; it does not change
the candidate's canonical full body, exact addressing/publication, pending receipt,
Lazy display state, binding read cursor or any preexisting full logical Offer
stamp, and allocates no new logical offer. It supplies no ACK, acceptance,
display, output or presentation-confirmation evidence. Later renderable mail may
progress in the same capture, and a completed stable pass is quiet once its
independent work is exhausted. A later independently admitted normal capture
retries the pending candidate; automatic in-context delivery of its unrenderable
shape and a new retry wake/timer are not promised. Unknown deferred IDs may remain
unknown to the model; canonical inbox/history/body inspection remains available.
No normal per-ID negative cache, body fragment or recovery cursor is introduced;
existing source, sizing, output, carry, partial and ledger bounds remain unchanged.
Pre-commit refusal or transaction rollback installs no deferral progress. After a
successful private commit, response/transport/write/flush loss retains that
private progress without granting delivery, ACK, display or confirmation authority.
A caller-visible error with an uncertain commit outcome is not proof of rollback.
Existing due-cache, owner-replay, capacity parking and downstream-loss limits
remain unchanged.


A newly admitted live Watch owner may physically restream its captured pending
ordinary offers once per presentation lease, independently of DP5 logical retry
eligibility. Recovery preserves every full logical Offer stamp, including
nonzero recorded u8 counts above the three-offer eligibility threshold from
supported concurrent recording. Canonical exact-key eligibility still decides
addressing, publication, effective pending receipts, this binding's settled-but-unread
mail and lazy state. Physical replay is not ACK, read-cursor advancement, lazy
completion, acceptance, health evidence or native wake outlook; logical due
continuation excludes only actual logical allocations.

The process-local registry retains at most 64 live-owner worklists globally,
not per seat or binding, each at most 256 ID/full-stamp pairs plus bounded scope: 256*(128 ID bytes +16 timestamp bytes
+1 count byte +1 truncation byte), a <=128-byte execution, 16-byte incarnation
and fixed bounded seat/binding_id/generation/native-session/lease bookkeeping;
bounded tree/allocator overhead is additional. Each live request has one worklist snapshot and the existing bounded logical ledger
snapshot. The first successful capture is final for that lease even when empty;
newly arriving offers never refill it. Initialization/progress installs only on
successful store return; refusal/rollback installs neither. The exact Live lease
and canonical binding_id, generation, native session and execution fence every
pull. Grace cannot use replay authority. Replacement starts a fresh pass; ledger incarnation loss abandons remaining work without same-lease refill.
Removal, disabled/stopped registry and daemon restart discard this local state.
Successful allocation followed by response/output loss consumes that lease's
attempt; replacement can recover canonically pending content. Existing downstream
silent-loss and daemon-restart limits remain unchanged.

Recovery replaces the ordinary source slice: at most 100 exact attempts, 32
hydrated bodies, 1803 keyed probes (3 + 100×18) and 100 availability seeks.
Separately bounded reconciliation is 256 known keys/2560 probes. Recovery does
not also run the 32-item carry revalidation or a normal ordinary-page walk.
Fresh discovery433, sizing352, 32 blocks/65536 actual encoded bytes, carry155731
and partial49415 remain unchanged. No normal cursor/carry/partial
or captured scan tuple advances during replay. Missing or standalone-unrenderable
keys finish physical attempts without proving settlement or releasing capacity.
The existing nonordinary outbox must be replayed/confirmed normally before fresh
ordinary recovery; no Message descriptor enters that outbox. Full stamp and
incarnation pruning at snapshot/application cannot overwrite newer logical
history. Recovery leaves current post-store native outlook unchanged, including
empty, mixed, final and active-recovery outbox/control-only quanta.


Canonical reader operations coalesce private presentation invalidation once per
actually changed binding at their existing transaction boundary. The added
source-derived envelope per changed operation/binding is one exact BindingId
lookup statement joining two indexed canonical relations (occupant_bindings and
seats), two fixed Hook/Watch consumer point reads, and at most two guarded
consumer updates. No retained binding history or all-consumer scan is added.
AdvanceCursors coalesces all its thread changes; complete-display coalesces each
already selected target; first-contact fast-forward coalesces all gaps, including
gaps beyond its returned-description cap. A historical unbound completion that
already selects N targets adds N times this envelope; the whole operation has no
new constant bound. This source accounting is not a measured SQLite VM, elapsed
time or disk-I/O bound; the physical query controls still require execution.

The exact canonical BindingId owns native session, seat, instance, generation and
execution; presentation rows have no second native-session field. Only matching
seat/instance rows whose primary generation/execution or passive-refresh
generation/execution matches that canonical scope are invalidated. Both-stale or
foreign rows remain unchanged. The helper updates only checked private passive
generation and content version counters; it changes no captured scan tuple,
cursor, carry, partial body, token or logical offer stamp. Zero consumers and
no-change operations require no private update, including established subagent
reader use. Counter corruption, exhaustion or later operation failure rolls back
canonical reader writes and all tentative private updates together. This
maintenance adds no V2 admission, receipt provenance, ACK, invitation acceptance,
channel health or native-wake authority.

Successful ordinary-or-Lazy completion may conservatively request a passive
canonical recheck for the admitted seat's current Live capable channels. The
registry holds one ephemeral pending bit per entry under its existing global
64-channel cap; it visits only that seat's currently registered entries, never
retained presentation rows. Repeated hints coalesce. A retained successful result
may hint again and establishes no fresh receipt delta; all-refused/error outcomes
and presentation confirmation do not hint. Registry bookkeeping follows release
of the canonical writer turn. Hint consumption performs bounded canonical
delivery work and confers no retry eligibility, offer stamp, reader advancement,
receipt/acceptance evidence, extra health timestamp or idle-wake permission.
Existing successful mod ACK health accounting, including AlreadySettled, remains
separate. Replacement/restart can discard a bit; initial owner drain, ordinary
canonical eligibility and the existing safety pass retain their own contracts.

Q3 publication observation uses the message-first ordinary/Lazy point SQL above
without enlarging the 100-manifest/200-probe/three-seek source allowance. The
production constants are shared with query-plan controls so those controls can
measure the actual statements, including mixed unrelated prefixes. This source
accounting is not a measured SQLite VM, elapsed-time or disk-I/O claim; physical
work still requires execution of those controls. Addressed ordinary publication
changes only the existing private passive generation/content counters. It does
not recreate a sibling-settled receipt or change native attention. The subsequent
canonical pull decides whether content is pending or passive and whether this
binding's own cursor still needs it.

Watch presentation mode is an explicit per-channel election (always supported in
`PROTOCOL_VERSION = 10`). Absent/false election keeps the historical Watch
wire and aggregate view; only capable Live owners receive presentation leases.
Worker and direct-producer sends compare their captured channel id and immutable
mode under the same registry lock as final enqueue and any existing active-push
health update. A replacement cannot inherit the old owner's frame or health.
Passive sends and failed enqueue add no health. A closed receiver retains a
capable owner's recheck bit only while that exact owner remains Live, without an
immediate retry kick; existing safety passes and reconnect's initial drain retain
their recovery roles. Enqueue is not socket-flush or model-uptake evidence.


### Queue wake observation race: accepted limit (2026-11-14)

The user accepts an observed-idle programmatic wake racing with later activity.
For a queue wake, canonical eligibility and current idle evidence are checked before
enqueue; an explicitly busy receiver is not queued. If it becomes busy afterward,
normal hooks may deliver the pending items before the already queued content-free
wake starts a later turn. That residual extra turn is accepted. Cancellation of an
owned obsolete queue entry is best effort and may fail or race with consumption.
It is not proof that no turn will run. This does not authorize enqueue into an
observed busy session, blind retries after uncertain acceptance, prompt suppression
by text equality, queueing message bodies, or treating queue acceptance/removal as
receipt evidence. Exact canonical target and ordinary body-delivery attribution
remain unchanged. This policy permits a future qualified transport; it does not
claim one is implemented. Design: `docs/superpowers/runs/2026-11-14-codex-queue-wake/design.md`,
“Current amendment: observed-idle enqueue”.


For the initial queue adapter, loadedness is a cooperative observation: a current
canonical connected top-level SessionStart binding, its live foreground process
fingerprint/kernel boot and its current native-session writer-lock file, rechecked
after helper initialization and at final authorization. The lock alone is not
proof that the runtime still has the session loaded. A normal SessionEnd disconnect
or missing lock refuses queue admission; any native fallback follows existing
canonical rules and cannot infer dormant authority from an ended binding.
If SessionEnd reporting is missed and failed writer cleanup retains the lock in a
surviving process, this observation can remain stale. It may admit a marker for an
unloaded session, which can remain pending until an explicit resume. This combined
failure is an accepted observation limit, not an asserted cross-process loadedness
query. It changes no seat continuity, binding attribution or receipt evidence.


### macOS queue wake identity: accepted limits (2026-11-25)

macOS has no `/proc`. The Codex adapter reads the receiver and helper through public
libproc and sysctl calls only (no task port, no private flavor). Descriptor and region
paths come from the kernel name cache, which can lag a rename, name another hardlink or
lose its directory. A recognized queue database or session lock therefore needs an
absolute path, one link, a regular file and a current `stat` identity equal to the
descriptor's own vnode; any mismatch refuses admission instead of being skipped. A
full descriptor buffer is treated as truncation and refuses.

Executable identity has no public text-vnode API. It is the process path whose current
identity, before and after a complete region walk, equals every file-backed mapping
of that path, one of them executable. Replacement, unlink and other images are refused.
Accepted limit: an in-place rewrite of the running executable keeps its inode, and macOS
permits it, so it is not detected between capture and validation. Helper quiescence uses
the same exact process, group and boot evidence as Linux. macOS answers EPERM for a
zombie-only group, so such a group reads Unknown until it is reaped, never absent; this
delays fallback, it does not weaken it. No version is a gate; observed facts are
evidence only.

### Queue wake stale authority: accepted limit (2026-11-26)

Shared by every queue platform, not macOS-specific. The queue path re-checks the wake
reservation (`wake::validate_reservation`) at selection, at intent preparation and at
arm. The seat's own `programmatic_wake` is part of the same authority: a seat flipped off
between selection and arm is refused at arm by the same path (`queue wake no longer
authorized`, NoEffect, native fallback within the same attempt). The reservation check
requires the instance-wide decision sequence to be unchanged, so any
decision anywhere on the node between selection and arm, typically during the helper's
start, makes the reservation stale. The queue then adds nothing: a refusal at selection
or preparation writes no intent, and one at arm records NoEffect with the refusal
`queue wake no longer authorized`. The same attempt falls back to the native wake, which
requires only that the wake is still owed. The wake is never lost, and native fallback
is the designed degradation. Under concurrent activity, a queue-eligible wake can
therefore be typed rather than queued. Found in the macOS qualification
(`mixed-order/group`), and present in the shipped Linux code. Seat-scoped validity for
the queue re-check is follow-up `ht-c877`, pending a design review of the shared
accounting. Required queue proof accepts this fallback only for `mixed-order/group`,
only for a correlated arm-time refusal, and only within the native six-second window.

### Queue wake target with `/side` sessions present (2026-11-27)

Queue selection (`queue_wake_selection`) censuses the seat's open connected top-level bindings (bounded:
more than 64 refuse the queue and stay native). One binding is its own target unless it is a concurrent
session (`concurrent_session`: an independent fork enrolled with `CheckInMode::Fork`) or an auxiliary session
(`auxiliary_session`, below), which is never a target. Several bindings are rooted only when they all share one
harness, one liveness pid, start stamp and kernel boot, and the adapter (`HarnessAdapter::wake_process_root`,
default `None`) names exactly one root among them; the root is then selected through every existing check
(registered, qualified native turn Ended, canonical, reservation target). Across processes, with no named root
or with two, the wake stays native.

The marker is the spike's S1 evidence (`docs/superpowers/runs/2026-11-26-per-seat-config-side-wake/spike-side-identity.md`):
a Codex `/side` session emits a null `transcript_path` on every hook event, a root a path. A later Codex that
persists the side chat's rollout (ht-z41e.43) gives its hook events a path instead, so there are two markers.
The Codex adapter reports (1) a null `transcript_path` on a top-level SessionStart, UserPromptSubmit, PreToolUse
or Stop event, or (2) a SessionStart `source: fork` whose `transcript_path` is a non-empty absolute path of a
regular file (no symlink) whose rollout first line has `/payload/thread_source == "tui_side_chat"`, as
neutral auxiliary-session evidence on the check-in claim (`CallerClaim.auxiliary_session`, guaranteed by
`PROTOCOL_VERSION = 10`). Cooperative evidence like the rest of the claim, it is persisted as the binding row's sticky
`auxiliary_session` bit (node migration 22, default 0, scoped to the row so a new binding starts at 0, never
cleared by a later non-null event) and nothing else: it never sets `concurrent_session`, which stays set only by
SessionStart `source: fork` ("Independent lifecycle forks (ht-i9a7)" is unchanged), and liveness, dormant-target
and successor logic never read it. Only queue root selection reads it. The Codex root is the one candidate that
is neither concurrent nor auxiliary, and only when every other candidate is auxiliary (a `/side` session,
whatever its `concurrent_session` bit); a non-auxiliary concurrent session (a real fork a user works in: a
SessionStart `source: fork` with a path whose rollout does not say `tui_side_chat`; a fork whose rollout does is
auxiliary, marker 2) makes the process rootless, so the wake stays native instead of waking
its undisplayed original. A lone concurrent or auxiliary binding is never a target.

Accepted limits. Marker 2 reads a client-local file the hook payload names: a hint under the cooperative model,
never authority. Only the fork's SessionStart carries it and it is read once, at that event; if the rollout's
first line is missing or incomplete at that read, or is not JSON of that shape, the bit is not set (the bit is
sticky, so a later event never sets it) and queue routing beside that side falls back to native (fails closed).
Model-visible text is unchanged. A root that itself emits a null `transcript_path` (a root run without a transcript, e.g. `codex
exec --ephemeral`, did in the 0.158 capture) reads auxiliary and loses only queue routing: the process names no
root and the wake stays native. A side that has emitted no hook event yet has no binding and is invisible to
selection, so the root is targeted while the side view is displayed; spikes S2/S4 showed that safe (the side view
and its draft survive). Harness modes that bypass approvals (Codex `--approve-for-me`, sandbox bypass) skip the
human ask a queued wake would otherwise raise; they do not change selection. "Never a wrong target" therefore
holds for every enrolled side: a session whose hook has run is either marked or a root. `/side` routing needs
hook-registered Codex: a binding enrolled only by plain CLI calls carries no evidence, two such bindings name no
root, and the wake stays native.

Busy-sibling rule `drop` (spike S2): a queued root turn started and completed while a side turn's tool was still
running, so only the root's own turn state gates the queue attempt; a busy side binding does not refuse it. The
native composer path keeps its all-bindings-idle admission (it types into whichever composer is displayed; a
`/side` composer reads non-Empty, so a native wake defers until it closes). The queue transport has its own admission
(`HostPort::admit_queue_wake`), checked once per queue attempt right before arm and root-scoped: the root binding's
hook turn state must be `Idle` (a root that turned `Busy` or `Unknown` after selection is refused for the ladder,
with no native fallback in that attempt and no receipt pending); identity, incarnation, epoch, budget and the
modal/blocked refusal are kept; Herdr `working` admits only when the root's process has side bindings
(`side_sessions`), a lone root keeps the refusal; an empty composer or an adapter-declared idle placeholder
(`ComposerPolicy::is_idle_placeholder`; Codex: the `/side` placeholder) admits. So does typed text the adapter
recognizes as a draft in its own composer (`ComposerPolicy::queue_keeps_draft`, default never; Codex: the composer
rows followed by a blank row and the `<model> <effort> · <cwd>` status footer, root or `/side`, single or split
pane; ht-162h). Drafts block a typed wake only because typing could submit them; the queue types nothing, and the
2026-11-14 spike (`draft_is_preserved`) observed the queued turn's prompt as exactly the wake marker, with the draft
left in the composer and submitted intact later as its own prompt. Any other typed text refuses: an open picker
or overlay that draws a row with the prompt glyph (the `/model` picker's `› 1. ...` reads as typed text and ends in
a key-hint footer, `docs/evidence/codex-queue-draft/`) keeps the modal hold; no focus
dwell, and native composer windows are neither read nor reset. The dispatcher lets a one-process queue candidate
through its `ActiveTurn` and `HumanInput` observations (only a blocked pane is excluded before the queue) so this
admission decides; any native path that follows still refuses a non-idle status and a non-empty composer in its own
final gate. Any admission refusal falls back to the native path, whose own gate then decides; a host without the
admission (named/tmux, hc) refuses it, so its seats wake natively. Accepted limits: (1) Herdr `blocked` or
`unknown` refuses even when it is the side view that is blocked (pane status cannot say whose prompt it is), so a
side approval defers the root's queue wake until it clears; (2) a main-composer draft that is exactly the side
placeholder text admits a queue wake (kept from ht-z41e.40; the queue does not touch the composer, so the draft
survives); (3) with siblings, a pane `working` that is in fact the root's own turn is admitted when the root's hook
reads `Idle` (the hook is the root's idle evidence; the observation-race limit of 2026-11-14 covers the residual
extra turn); (4) a queue wake beside a draft starts a turn while the user is composing: the agent's turn runs and
the user's draft stays theirs to submit (Codex accepts typing during a turn); the draft recognizer is screen
inference, and an overlay that drew a blank row and a model/path footer under a prompt-glyph row would read as a
draft (none is known; a custom Codex statusline fails closed to the refusal). The native-fallback claim keeps native
admission (`GuardFor::NativeFallback`), so a native fallback beside a draft still refuses.

The intent's target is the root (`wake_intents.target_json`, unchanged); the other sessions of its process are
recorded in the nullable `wake_intents.side_sessions` column (JSON array of native session ids, NULL when none;
`WakeIntentPreparation.side_sessions`), a diagnostic the wake e2e driver reads. Arrival: a queued wake is awaited
on the root session's contact: the scheduler records the intent's root native session UUID with the attempt and asks
whether any call claiming the seat from a binding with that UUID (so a root that re-registered under a new binding
id still counts) arrived since the reservation. A side session's contact neither settles it, nor lifts its
`unreceived` record, nor re-arms a retype; it is also fulfilled by a qualified turn of the exact target scope. The
receipt scope follows the transport actually used: a native wake, including a queue-selected attempt that fell back
to native (stale-authority NoEffect, or `programmatic_wake` flipped off before arm), keeps any-binding seat contact
as its receipt evidence (S3 shows the woken root turn carries the root session id, but the native receipt asks only
that the seat was heard from).

### Qualified native-turn observation for queue wake purpose (2026-11-14)

A canonically validated native turn-start, or qualified new EndFirst after a lost Start, from an exact top-level binding/session,
execution/generation and live process scope may fulfill the logical purpose of a
previous queue wake: the target became active. It is not queue-consumption proof,
body display, receipt evidence or invitation acceptance. A user-started turn may
satisfy this purpose while an older marker remains; its cancellation is best effort.
Generic seat contact, sibling activity, queue absence and newer attention do not
supply this observation. Physical effect phase/owned IDs and helper-cleanup
uncertainty remain independent of logical fulfillment.

The qualified observation uses validated adapter-native turn IDs and bounded
durable current-turn state, ordered by canonical acceptance. It does not assume
wall-clock ordering or sortable native IDs. Ordinary current-ID repeats and
End-first reports are idempotent; a mismatched End cannot idle a different active
turn. Matched Start/End bootstraps queue eligibility. Missing metadata leaves
ordinary hook delivery available. Native turn payloads never enroll/reconnect or
move bindings; exact canonical claim checks precede qualified recording.

Accepted limit: these best-effort, non-journaled native hook reports provide
observation order, not proof of actual runtime chronology. An arbitrarily delayed
old payload with an ID no longer current may be observed as new. No lifetime replay
proof or unbounded seen-ID history is claimed. This cooperative wake observation
changes no receipt provenance and cannot authorize another add for the same durable
attempt. The storage/report prerequisite is inactive until scheduler integration
implements and qualifies the separate logical and physical state transitions.


### Queue helper recovery and logical retirement (2026-11-14)

Logical wake fulfillment/scope retirement is distinct from physical queue effects
and helper cleanup. Canonical scope end/replacement can retire a frozen intent;
disconnection, host loss and unreadable processes alone cannot. Retirement never
ends or moves a binding and never creates dormant wake authority.

After logical retirement and positively observed helper quiescence, a new guarded
wake may proceed despite an uncancelled marker. An eligible dormant resume may
therefore consume a residual marker and cause an extra turn. This is the accepted
best-effort cancellation limit; queue absence/deletion is not delivery or receipt
proof and never authorizes replay of the same attempt.

An old-owner Prepared intent with no arm nonce proves no authorized add. Recovery
may allow freshly guarded native fallback while preserving unconfirmed helper
cleanup and forbidding another programmatic helper for that cohort. A crash
between spawn and witness persistence is resource uncertainty, not a possible
queue submission. Ownership must be canonically revoked before this disposition.

Helper recovery observes exact process birth/kernel boot and group absence; it
never signals stored raw PIDs/groups. Unreadable is Unknown. Boot change or old
leader ended plus group absent supplies bounded cooperative quiescence evidence,
not proof against arbitrary detached descendants. Active possible-effect and
helper-uncertain rows remain retained; logically retired, quiescent rows may be
pruned after bounded best-effort cancellation and removal of wake-work references.
See the design's Activation contract for the complete bounds and CAS rules.

A same-owner refusal CAS that moves an unarmed Prepared intent to NoEffect also
revokes its add authority. If its exact Add operation has no committed witness,
freshly guarded native fallback may proceed while cleanup remains quarantined
and programmatic retry remains fenced. This is resource uncertainty only, not
proof of reaping or permission to prune. A committed witness, even when its
callback reply was lost, excludes this unwitnessed exception.

The native-only resource exception also covers a logically retired intent whose
List/Delete helper remains SpawnPending without a committed witness after
canonical owner revocation. The uninitialized cleanup helper cannot submit an
add; retain the original effect phase/IDs and helper uncertainty, forbid further
programmatic helpers, and require a fresh fully guarded native wake. This does
not prove cleanup or authorize pruning, and does not cover Active possible effects
or witnessed helper uncertainty. Durable witness state, not a lost callback reply,
decides which case applies.


### Accepted external queue polling latency (2026-11-15)

The user accepted receiver polling latency for programmatic Codex queue wakes:
approximately one ten-second polling interval in the inspected runtime plus
processing overhead, qualified with a 15-second window. This changes queue wake
latency acceptance only; native wake limits, observed-idle admission, priority,
body/receipt authority and no-blind-replay rules are unchanged. Queue acceptance
still does not prove target activity or delivery. This is an accepted runtime limit,
not an exact-version admission gate or permission to add a native poke after enqueue.

### Bounded native-only queue degradation (2026-11-15)

Programmatic wake is an explicit per-seat opt-in (ht-z41e.4): the human-tier seat config
key `programmatic_wake on`, set with `ht human config seat set --seat S programmatic_wake on`.
The daemon reads it for the reserving seat inside the queue selection transaction, so a toggle
applies to the next attempt without a restart, and re-reads it at arm. A read error fails
closed: the attempt selects native, never the queue. Off (the default) preserves native wake.
The `programmatic_wake` key of `node/settings.json` is obsolete: it still parses and has no
effect. The switch gates only new adds, per seat. Retained effect fences and cleanup continue,
including List/Delete helpers, while it is off, for every seat. Authority to use the queue
transport therefore belongs to the person who wrote the seat's key (operator tier,
`operator:local-user:<uid>`), not to the node.

After 30 seconds from the immutable successful arm timestamp, an Active
Accepted/Unknown intent with positively confirmed current-helper quiescence may
permit a fresh fully guarded native wake. Armed, in-flight and helper-uncertain
states remain fenced; absent arm evidence fails closed. Elapsed time does not
prove cancellation, queue absence, consumption or delivery. Physical phase, owned
IDs, logical status and the programmatic fence remain; a residual queued marker
may still run later and cause an extra turn. The intent records queue_unreceived
as a diagnostic, never a receipt or fabricated seat contact.

A lost result write is retried only from the typed result returned after the Add
control callback has ended, with its exact existing owner/arm ticket/nonce. A
node-owned collection reserves capacity before possible Add (at most 4096 unique
attempts, no effectful-result eviction). The existing recovery tick fairly retries
bounded metadata work; no helper, Add or cancellation is replayed. Failed writes,
failed reads and an exact still-Armed ticket remain pending. A false CAS reply
alone does not settle the entry: a canonical read must prove terminal state or
permanent ticket inapplicability. The collection remains node-owned and shutdown
bounded; a process restart uses the existing prior-owner recovery. Positive helper
cleanup alone never reclassifies an in-flight same-boot Armed callback.

The allowance covers one native effect per genuinely newer canonical attention
frontier. All applicable origin/cohort blockers are claimed atomically, using an
exact reservation/owner/ticket and componentwise publication high-water across
all seven frontier scalars (sequence/offset pairs keep their publication order).
A newer reservation, elapsed time or contact alone grants nothing. Disappearing
and reappearing old pending items do not reset coverage. Metadata reads/replays
never grant a second external submission. Submitted, Unknown, error, cancellation,
crash or a missing completion retain spent coverage. Only a matched typed
pre-submit NoEffect (the host returns no submission) restores exact prior
coverage; generic outcomes/errors are not that proof. Late/stale/partial group
completions cannot release newer claims. Completion uses a bounded noncancelled
metadata budget; failed release stays spent. Native submission retains ordinary
final idle/owed/lease guards, Composer verification and closed-loop unreceived
handling. No queue replay or logical/effect retirement follows from this exception.

For still-unread threshold-admitted lazy work already covered by its queue
reservation, candidate discovery reuses the same due/blocker/high-water predicate
as the writer claim. The derived bit is selection evidence only; the existing
wake lane rechecks canonical eligibility and keeps its spacing/backoff and lazy
owed check. No frontier, publication or seat contact is cleared or fabricated.

Soft-deadline pokes publish no new attention frontier. While a retained possible
queue effect covers that attention, they earn no additional native fallback
allowance and remain suppressed. This conservative reminder limit leaves ordinary
fallback for genuinely newer attention and the sender's overdue warnings intact;
no publication or frontier is fabricated to authorize another poke.

Cooperative legacy activity may refresh the process-local turn book without
canonical queue qualification. It does not authorize host wake hints: hint
eligibility requires the separately accepted canonical binding edge. Unregistered,
wrong-host, held and subagent claims gain no hint publication from legacy refresh.

A qualified same-scope EndFirst for a different native turn ID beyond the arm
observation ordinal may fulfill logical wake purpose when its Start was lost.
It is completed activity evidence, not a receipt and not a matched Start/End
queue-admission baseline. Existing current-Started/mismatched-End protection and
the accepted delayed-ID observation limit remain.
## Deferred canonical notice presentation (2026-11-15, ht-jr1g.5)

An explicitly elected manual Watch consumer (supported in `PROTOCOL_VERSION = 10`) may buffer
an emitted page without declaring its notices presented. The daemon freezes each Notice's complete
canonical WarningRef and positive projection ordinal in the existing private context_key string,
versioned `dn1:<sequence>:<event_seq>:<ordinal>` (at most 65 ASCII bytes). Malformed or unknown tags,
including retired descriptors, are corruption and reject before effects. Historical wrappers accept
the string; their old confirmation can retire an outbox but cannot advance the deferred frontier,
so a subsequent default pull reoffers it at least once. No peer wire, caller authority or receipt
provenance changes. Default Watch and Hook consumers retain allocation-time notice settlement.

Manual allocation validates but does not advance the binding's notice frontier. Existing current
binding and presentation-lease admission governs confirmation, even if another reader already covered
all captures. The daemon removes already-covered ordinals, compares the remaining full references
AND ordinals to its exact oldest pending prefix, then advances that frontier and retires the emitted
non-control descriptors in one transaction. A prefix mismatch retires nothing and acknowledges no
controls. Client counts, keys and IDs are never frontier authority. A default pull cannot automatically
consume an unretired tagged Notice; execution reset preserves the unadvanced canonical frontier.

An emitted Open Attention control for a manual, channel-owned consumer (or a non-read-only `HookPull`
consumer with an unoffered seat-addressed handoff alert) may also freeze a legacy
warning-offer cutoff in its private context_key as `lw1:<decision-sequence>` (at most 23 ASCII bytes).
Only confirmation of that exact requested, unretired, applicable control under the current binding
and token advances warning_offer to the captured cutoff, after all page validation and in the same
transaction. It never reads a newer cutoff at confirmation. This records the legacy attention offer,
not a warning-body receipt, obligation settlement or notice-frontier advance. Lifecycle output,
omitted or foreign controls, AttentionCleared and duplicate confirmation cannot supply that evidence.
A default pull cannot flush-confirm an unretired tagged Attention control, while confirmed `HookPull`
attention advances `warning_offer` through its `lw1:` control without granting receipt authority. Modern notice eligibility
remains independently governed by its projection ordinal; inherited scalar legacy-offer semantics do
not become an exact per-warning presentation claim.

The bounded local envelope carries raw existing Watch items, opaque same-token item keys and an opaque
confirmation receipt. Limits are 32 items / 64 KiB model content, 72 KiB framed transport, 8 KiB metadata and
4 KiB confirmation stdin. Confirmation declares every currently emitted Notice, Invitation and Attention
accepted unchanged into the exact current branch AND model-bound context, under the same owner and
revision. AttentionCleared has no model body: its exception is the exact owner-scoped local clear
actually applied, never fabricated context evidence. Ordinary ACK, lazy completion and invitation
acceptance keep their existing independent predicates and provenance. A success result proves only
emitted-page confirmation, never that all retained token slots retired.

Hidden Attention under Unknown supplies no receipt or proof. Its empty page continues the existing
bounded cancellable pull scan, because canonical relevance may progress without another event. An
actually emitted nonordinary page parks until explicit confirmation or owner teardown; no automatic
flush confirmation occurs in this opt-in mode. Lost output, reload, overflow or ambiguous confirmation
leaves canonical replay available. One unaccepted page may block fresh canonical ordinary allocation;
this is accepted bounded backpressure. Local protected storage cannot promote content ahead of the
existing priority/deadline/stable-tie order. Pending notice wake evidence remains above the unadvanced
frontier; threshold, idle, busy, process, host and native composer gates are unchanged.

### Operator wake quarantine clearance (2026-12-06, ht-sw3a)

When a cross-restart `wake_intents` row stays quarantined (`cleanup_quarantined = 1`) because its saved
helper witness keeps returning `WakeHelperPresence::Unknown` (for example on the same kernel boot where the
helper probe cannot prove quiescence), `QueueRecovery` stays fail-closed rather than guessing quiescence.
`herdr-threads wake list [--seat SEAT]` inspects unresolved or quarantined rows read-only, and
`herdr-threads wake clear-quarantine [--seat SEAT | --attempt ATTEMPT]` runs a read-only dry run; only an
explicit operator confirmation `herdr-threads human wake clear-quarantine --yes` (admitted only when the
local peer UID matches the elected daemon owner, refused to agent sessions, gated by capability
`wake.quarantine_clear_v1`) executes inside one `BEGIN IMMEDIATE` transaction:

- Eligibility at clear time is classified strictly from durable store state — quarantine status, phase, and
  prior boot (`cleanup_quarantined = 1`, `phase != 'armed'`, and `owner_boot != current_daemon_boot` with
  no current-boot activity) — never by re-probing live helpers (`probe_helper == Unknown` is neither
  re-checked nor required at clear time). Healthy non-quarantined rows are untouched.
- Rows with `phase = 'armed'` (an actively armed in-flight helper) or current-boot active rows
  (`owner_boot == current_daemon_boot` or `helper.owner_boot == current_daemon_boot`) are NEVER cleared
  and are reported as skipped (`armed` / `current_boot_active`).
- Omitting both `--seat` and `--attempt` targets **every** eligible prior-boot quarantined row across all
  seats.
- **Operator assertion and accepted risk:** Unlike `QueueRecovery` (which retains active possible-effect and
  helper-uncertain rows fail-closed), settling a prior-boot `Active`/`Unknown` `Add` row removes its
  `UNRESOLVED` `replay_scope` fence and lets a fresh programmatic wake proceed. By passing `--yes`, the
  operator asserts that no prior-boot helper for the targeted intent(s) is still live and accepts the risk
  of a duplicate or delayed programmatic wake if a prior-boot `Add` helper were still running or completed
  late.
- Eligible prior-boot quarantined rows clear `cleanup_quarantined = 0`, increment `revision`, set
  `updated_at`, record `cleared by operator:local-user:<uid>` in `diagnostic`, settle `logical_status =
  'scope_ended'` when `'active'` and `phase = 'no_effect'` when `'prepared'`, clear stuck
  `wake_work` reservation / `unreceived` / `last_lazy_ordinal` blockers on the seat without altering the
  retry ladder, and kick the wake and queue-cleanup lanes so pending wakes resume.
