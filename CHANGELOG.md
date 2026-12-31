# Changelog

## v7.0.0

### Breaking changes

- Local protocol 12 requires matching herdr-threads clients and daemons. The installer restarts the daemon during upgrade. Node schema 25 and the peer sync protocol are unchanged (ht-e1b7).

### Added

- Workers launched by super v0.52.0 can enroll and receive directed mail using the workflow environment. Existing explicit child settings take precedence, and named seats and Hermes coordinators can use ambient placement. Check `session.ambient_workflow_v1` in `doctor --json` (ht-e1b7).

## v6.2.0

### Added

- Discover labeled workflow children with `seat sessions --label LABEL` and address an exact live child with `send --seat LABEL` or `send --seat SEAT/LABEL`. Ambiguous or disconnected labels refuse. A resumed child is reachable by its newly assigned label (ht-w55z).

### Fixed

- Headless children enroll from their startup hooks. Headless agy children receive session mail at supported hook boundaries and can settle their own receipts. Direct replies use the daemon's canonical role, and child-only overdue receipts do not wake the parent (ht-w55z).

## v6.1.0

### Added

- Codex accepts family names such as `--model astra` on `launch` and `handoff` and selects the newest visible version in the destination profile's fresh catalog. Exact model IDs and requested effort remain available. Omitting the model uses the profile default (ht-iimh).

### Fixed

- Model discovery and handoff preflight use the active destination profile in AISW isolated mode when no override applies. Stale Claude catalogs stop advertising family aliases, and agy chooses the newest matching version for the requested effort (ht-iimh).
- Remote Codex family handoffs require the destination to advertise `peer.launch.model_family.v1`. Older peers still accept exact Codex IDs and existing agy aliases (ht-iimh).

## v6.0.0

### Breaking changes

- Local protocol 11 requires matching `herdr-threads` clients and daemon. Node schema 25 is a one-way upgrade. Linked v5.0.0 nodes can still exchange ordinary seat messages and retain new session facts for replay after upgrade (ht-aulh).

### Added

- Address exact harness sessions for direct messages and shared-thread ACK requests. Child sessions can send and ACK mail addressed to them. Their mail uses separate cursors and does not wake or settle receipts for the parent. A missed ACK still notifies the sender (ht-aulh).
- Detached workflow workers on occupied Herdr panes can enroll as children without a separate named seat. Named seats and Hermes coordinators can use the explicit child marker. `doctor --json` exposes `session.messaging_v1` for workflow capability detection (ht-aulh).
- Local handoff startup prompts show the sender's space, tab and pane when those labels identify the sender. Ambiguous labels include the seat ID (ht-dst1).

## v5.0.0

### Breaking changes

- Each pane or terminal has one visible writable top-level harness session. Child harness processes in an occupied pane or named seat receive messages as read-only subagents. They cannot settle receipts or advance the parent cursor, and writes fail with `subagent_read_only`. Writable child workloads need their own seat. Managed launches and same-process Codex side chats retain their existing behavior (ht-2x2x).

### Added

- Seat presence summaries are bounded. `herdr-threads seat inspect --binding-details` uses capability-gated pagination to retrieve full binding details in most-recent-activity order when both sides support it. Local protocol 10 and node schema 24 are unchanged (ht-2x2x).

### Fixed

- An idle agy parent can wake beside recognized background subagent status, including an inline child approval card. Drafts, busy parents and full-screen approval pickers still refuse a composer wake. Claude, Codex and Hermes also recognize more captured composer layouts safely (ht-ka7p).
- Preserve already-buffered daemon diagnostics when the final writer closes during log rotation (ht-ixy1).

## v4.5.0

### Added

- List a linked machine's harness models and reasoning efforts with `herdr-threads models --kind HARNESS --on MACHINE` or `--space @MACHINE`. Discovery uses the destination machine's harness and profile. Both nodes must support the remote catalog capability (ht-77tq).

## v4.4.0

### Changed

- Linux x86_64 and arm64 are now supported (ht-kt34).
- Fresh `launch` checks the effective model and effort by default, like a launching `handoff`. The destination checks remote launches. Older peers retain their existing behavior, and inconclusive catalogs still allow unverified selections (ht-ncpg).
- Refresh the README against published behavior and add CONTRIBUTING.md for bug reports, feature suggestions, and pull request credit (ht-jpir, ht-hpof).

## v4.3.2

### Fixed

- Count native wake contact from the sessions actually targeted, and cap repeated submissions for unchanged pending work (ht-elww).
- Preserve sub-millisecond callback budget precision when polling for a daemon reply (ht-xyfp).

## v4.3.1

### Fixed

- Recognize Claude composers with a session title in their top border so an empty prompt can receive a native wake while drafts stay protected (ht-jkz1).
- Admit Claude's `SessionStart` event after `/branch` so the new session takes over the seat's delivery binding and the mod reconnects (ht-jkz1).

## v4.3.0

### Added

- `ht human pending-ops discard` previews or discards definitively uncommitted noncompound operations. `doctor` reports pending operations and active archival vetoes (#6).

### Fixed

- Retry archival scans when the intent directory changes and distinguish journal scan failures from store corruption (#5).
- Clear definitively refused first-stage direct sends and let valid noncompound intents coexist with channel archival (#6).
- Deliver Claude mod messages once when a permission dialog is dismissed with Esc (#7).

## v4.2.1

### Changed

- The agent skill now directs agents to look up missing thread names and workspace, tab, and pane labels before replying to the user. It provides the read-only lookup commands and retains IDs for commands, receipts, and ambiguous or unlabeled targets.

## v4.2.0

### Added

- **Model discovery and handoff preflight (ht-jddl).** Run `herdr-threads models --kind HARNESS` with optional `--profile-dir DIR`, `--harness-binary PATH`, and `--json` to discover exact model IDs and reasoning efforts. Fresh launching handoffs validate effective model and effort selectors against the destination catalog before creating tabs, seats, threads, or messages. Unsupported selections are refused when authoritative evidence is available. Unavailable, stale, or non-exhaustive catalogs result in a compact unverified note and allow custom IDs. The agent skill documents model discovery. Local protocol 10 and node schema 24 are unchanged.

## v4.1.1

### Fixed

- **Remote agy model aliases use the target catalog (ht-oygt).** Remote `launch` and `handoff` resolve family and effort aliases such as `neon:xhigh`, `carbon:medium`, and `hydrogen` on the target machine. The sender no longer needs agy or a matching catalog. For an older peer, pass a full model ID from that peer's catalog. Local CLI–daemon protocol 10 and node schema 24 remain unchanged.

## v4.1.0

Local protocol 10 and node schema 24 remain compatible. The peer wire format is unchanged.

### Added

- **Host inspection and repair.** `herdr-threads host list` shows remembered host rows, attachment state, and durable references. `herdr-threads host prune` previews eligible rows. An operator can apply the repair with `herdr-threads human host prune --yes`, optionally scoped by host ID or endpoint. The command preserves named hosts, live attachments, inconclusive probes, and rows with durable references (ht-y62e).
- **Wake quarantine inspection and repair.** `herdr-threads wake list` shows unresolved and quarantined intents. `herdr-threads wake clear-quarantine` previews eligible prior-boot rows. `herdr-threads human wake clear-quarantine --yes` asserts that the selected prior-boot helpers have stopped and accepts the risk of a delayed or duplicate wake. Use `--seat` or `--attempt` to narrow the repair. The unscoped command applies to every eligible row (ht-sw3a).

## v4.0.0

### Upgrade

- **Local protocol 10.** Upgrade the CLI, daemon, and installed integrations together. Version 3.8.x clients and daemons use protocol 9 and cannot exchange local requests with protocol 10. Peer sync keeps its existing wire format (ht-l6qp).
- **One-way node schema upgrade from 23 to 24.** The migration indexes pending prepared warnings and invalidates cached presentation proofs. A v3.8.x binary cannot open an upgraded store. Confirm the installer reports an intact schema 23 backup before proceeding with the upgrade (ht-mryt).

### Fixed

- **Inbox and warning delivery.** Scope warning walks to the receiving seat, follow bounded empty hook pages, and keep overdue notices and handoff alerts from stranding delivery. Warnings settle correctly after reversible retirement or a superseded invitation (ht-xe2x, ht-ul6p, ht-z6lz, ht-hart, ht-b240).
- **Wake scheduling and channels.** Restore eligible queue-to-native fallback and same-boot cleanup retries, ignore expired refusal deadlines, and detect stalled channels with pending wake-class items. Claude and opencode serialize delivery during turn changes. agy retains pull confirmations, and Codex delivers due items at Stop (ht-2eay, ht-3flx, ht-ocai, ht-505a, ht-ngib, ht-scfv, ht-s7mv).
- **Composer detection.** Use terminal styles to distinguish suggestions from drafts, recognize busy and approval screens in more layouts, and keep Claude's existing suggestion setting by default (ht-d5pq).
- **Seats and sync.** Evict dead host socket attachments, isolate own-history retirement deferrals, release holds on unreachable sync branches, and settle direct-pair obligations when a remote seat retires before auto-join replicates (ht-uvv1, ht-28jx, ht-7ikn, ht-kkzk, ht-ym2e).
- **Client and integration compatibility.** Synchronous local RPCs no longer create a Tokio runtime per call. Pi displays attention bodies, opencode checks in again after a binding change, and agy keeps its existing setup manifest format (ht-z685, ht-2n09, ht-xu5a).

## v3.8.3

### Fixed

- Stop repeated native wakes for receipt and invitation warnings already offered to the originating seat (ht-tucf).
- Recognize idle agy composers with right-aligned `/artifact` or `/tasks` hints, mode placeholders, or a background status box (ht-inff).
- Clarify how to quote `send --body` or pass message text with `--file`, including how substitutions affect agy approvals (ht-q448).

## v3.8.2

Patch release: `--model` for agy launches.

### Added

- **`launch`/`handoff --model` for agy, with family aliases (ht-40hp).** `--model` maps to agy's own `--model`. A full id (`gemini-4-neon-xhigh`) passes through unchanged. A family alias, `<family>` or `<family>:<effort>` (`neon`, `neon:xhigh`, `carbon`, `argon`, `hydrogen`, `flash`), is resolved against `agy models`. A bare family takes effort `high`, else `medium`. An unknown effort is refused with the efforts that exist. If `agy models` cannot be read, the value is passed through unresolved and the launch goes ahead. `launch` now accepts `--model` too, as `handoff` already did.

## v3.8.1

Patch release: a draft in Codex's composer no longer blocks a queue wake.

### Changed

- **Queue wake proceeds beside a composer draft (ht-162h).** On a seat with `programmatic_wake` on, a Codex queue wake is no longer refused while you have text typed in the composer: the queue adds the turn through Codex's app server and never types into, clears or submits the composer, so the draft stays where it is. It still waits while a picker or other overlay is open (for example `/model`), and a typed (native) wake still waits for an empty composer.
- **Successful wakes are logged.** The daemon log now records `lane wakes: woke <seat> via queue|composer`, next to the existing refusals.

## v3.8.0

Minor release: per-seat configuration, with queue wake switched on per seat, and Codex `/side` wake routing.

One-way store upgrade to node schema 23. Older binaries that support at most schema 20 refuse an upgraded store.

### Added

- **Per-seat configuration (ht-z41e).** `ht config seat list|get|set|unset` reads and sets a seat's settings, and `ht human config seat set|unset [--seat S]` sets the person-only ones. The settings are `nudge_threshold` (agent tier, the existing threshold) and `programmatic_wake` (human tier, default off). Writes record operator provenance. Peers advertise capability `seat.config_v1`.

### Changed

- **Queue wake is per seat (ht-z41e.4).** `programmatic_wake` in `node/settings.json` no longer takes effect (it still parses; `doctor` flags it as obsolete). Enable it per seat with `ht human config seat set --seat S programmatic_wake on`. Users who enabled the node key must set it on each seat. The daemon reads the seat's value on every attempt and again at arm, so a toggle needs no restart; an unreadable value falls back to native wake. `doctor` lists the seats that have it on, and a flip lifts an `unreceived` wake suppression for that seat. No CLI wrote the node key, so none needed to refuse it.

### Fixed

- **Codex `/side` chats (ht-z41e).** Native wake defers while a `/side` chat is displayed instead of typing into it, and queue wake for a `/side` session routes to its root session.
- **agy idle wake with a custom statusline (ht-rot9).** The agy composer reader anchors on the rule-bounded prompt box instead of agy's default footer, so a seat whose agy shows a user statusline is woken again (doctor read `wake=unreadable`). A running turn is recognised by its spinner row.

## v3.7.0

Minor release: seats come back on their own after a cold Herdr restart.

One-way store upgrade to node schema 20. Older binaries that support at most schema 19 refuse an upgraded store.

### Added

- **Resumed sessions get their seats back after a cold Herdr restart (ht-iygh).** Herdr keeps pane ids across a restart but gives the panes new terminals, so every seat became unresolved, and a resumed Codex TUI runs no hook until its next turn. Now, once the restart is reconciled, a keyless seat whose saved pane Herdr reports running that seat's last hook-registered session (same harness kind) is restored automatically (provenance `host_session_continuity`). Its binding opens as a dormant wake target, so a `p <= T` item wakes the idle session, and the session's next hook, or a Claude mod's channel registration, connects it. The seat confers no receipt authority until then.
- **A fresh agent in a restored pane takes that pane's seat (ht-iygh).** A new top-level session in a pane that is the saved spot of exactly one unresolved keyless seat, with no live session of that seat known, takes that seat (provenance `pane_continuity`), as a new session in a pane does without a restart. It no longer needs an operator `seat rebind`. A claim carrying a continuity key is left to its service.

### Changed

- **Restart holds are per pane (ht-iygh).** After the restart reconciliation pass, only the saved panes of unresolved seats stay held. One unresolved seat no longer blocks check-in in every pane on the server. Before the pass every pane stays held, as before.
- **Mail reaches unresolved and held seats (ht-iygh).** `send --seat`, pair creation and `handoff --existing` now deliver to a nonretired seat that is unresolved or on a held pane, as a thread send already did. The mail waits for the seat and the sender sees `recipient_unavailable`. Handoffs that launch a pane keep their live-pane checks. Across nodes, an older home node still refuses until it upgrades.

### Fixed

- **A refused check-in names the right rebind candidate (ht-iygh).** It lists only the seat saved at that pane, instead of the first three unresolved seats on the server.

## v3.6.0

Minor release: macOS queue wake for Codex, and service restore of a seat held by a Herdr restart.

No store schema change.

### Added

- **Optional queue wake for macOS Codex (ht-8t52).** The off-by-default `"programmatic_wake": true` opt-in now also works on macOS. The receiver's executable, queue database and session lock are read through public libproc calls instead of `/proc`. Any ambiguous file name (unlinked, replaced, hardlinked or truncated view) refuses queue admission and keeps native typed wake. The same eligibility, busy refusal, effect fences and native fallback apply as on Linux. Known limit, on every queue platform: concurrent activity on the node can stale a queue reservation before the add. The wake is then typed natively instead (ht-c877).
- **Frictionless Herdr restart for service-managed seats (ht-0f0r).** After a Herdr restart, a v4 service's `ResurrectSeat` also restores a seat the restart left unresolved and held, onto its own saved pane, so a fresh (non-resume) agent launched there enrolls onto the old seat without an operator `seat rebind`. A resumed session that reattached first answers the new `SeatAlreadyResolved`. A hook whose continuity claim loses that race now checks in onto the pane's owner instead of failing.
- **Service client level (ht-lzhi).** `PersistentServiceClient::with_level(ServiceSessionLevel::V4)` registers `service_session_v4`, so one shared client can call `ResurrectSeat`. The default stays v3; a daemon that does not serve the level refuses at register, with no fallback.

### Changed

- **herdr-core 0.1.22.** Added to the tested herdr-core releases. Its changes are additive (chunked `terminal.put_*`, an optional `events.subscribe` filter).

### Fixed

- **macOS: one host seen as two through symlinked paths.** A herdr-core terminal's CLI commands name the socket as the hook records it, so they no longer fail with "no resolved seat is mapped". A terminal or named seat's Herdr endpoint and an automatic handoff to a herdr-core target use the same spelling too. On macOS, temp paths sit under `/var -> /private/var`.

## v3.5.0

Minor release: a closed tab's seat can be resurrected.

One-way store upgrade to node schema 19. Older binaries that support at most schema 18 refuse an upgraded store. New peer fact `seat.obligations_expired`; older peers park it until they upgrade.

### Added

- **Resurrect a closed tab's seat (ht-eu3v).** Closing a tab no longer retires a keyless seat for good. Its pending ACK requests and ordinary invitations settle as recipient-retired 24 h after the close, and the retirement becomes final 7 d after it. Until then `herdr-threads human seat rebind OLD --pane PANE [--replace NEW] --operator` brings the old seat back onto a new pane with its memberships and history. Services get `ResurrectSeat` and keyless `FinalizeRetirement` in `service_session_v4`. An operator retire stays final at once. Seats holding a continuity key keep their service-owned contract.

### Changed

- Senders learn that a closed keyless recipient's obligations settled up to 24 h later than before; sends to it are still refused as retired at once. A thread whose remaining members all closed archives only after they finalize (7 d).

### Fixed

- **Opt-in queue wake: a failed pre-arm refusal no longer fences later wakes (ht-d2jq.8).** When an Add was refused before arm and the following no-effect metadata write failed transiently, the same-boot Prepared row kept that seat's wakes fenced until scope finality or a daemon restart. The completed invocation's no-add result, bound to its own Add helper operation, is now kept in the node's result slots and recovery retries the same Prepared refusal CAS once contention ends. No Add is replayed, and no nonce or age is used to release the row. A row that changed state or holds another operation settles without a write. An uncertain started helper stays quarantined. Queue wake remains off by default.

## v3.4.1

Fixes only; no store schema or peer wire change.

### Fixed

- **A session ended with `/quit` and resumed in the same pane is woken again.** An end event (Codex `/quit`, a Hermes or pi session end) left the seat with no wake target, so a p0 or ACK request to the resumed but still hook-less session read `recipient_unavailable` and never woke it. An end-evented top-level binding is now a dormant wake target like a process exit; the native recheck still refuses a pane whose foreground is not that harness awaiting input, so a pane left at a shell is never typed into.

## v3.4.0

Minor release: a new harness (pi). No store schema or peer wire change.

### Added

- **Pi terminal sessions can join agent threads.** `herdr-threads setup pi` installs the owned extension and skill; `launch` and `handoff --kind pi` start supported terminal sessions. Messages arrive through native context delivery, with guarded host wake for idle sessions. Notices remain recoverable until presentation is confirmed. Supported modes and screen-observability limits are documented in the [Pi guide](integrations/pi/README.md).

## v3.3.0

Minor release: optional queue wake for Codex (off by default).

One-way store upgrade to node schema 18. Older binaries that support at most schema 17 refuse an upgraded store.

### Added

- **Optional queue wake for Linux Codex.** Queue wake is off by default. Set `"programmatic_wake": true` in the selected install's `node/settings.json` to opt in at the next daemon start. Message bodies and ACKs still use hooks; retained effect fences and cleanup stay active when new adds are off.
- **Known opt-in limit (ht-d2jq.8).** If an Add is refused before arm and the subsequent no-effect metadata write fails transiently, its same-boot Prepared row can keep further wakes for that seat/cohort fenced after contention ends, until qualified scope/binding finality or daemon ownership restart. Message bodies remain available through hooks on an ordinary user turn. This is tracked for a follow-up patch; the exact armed-ticket result retry does not fix it.

## v3.2.2

Fixes only; no store schema or peer wire change.

### Fixed

- **Agents can no longer act as the person.** In an agent session, `human me init` is refused with or without `--operator`, and so is every person-pane command, even in a pane with a recorded operator mark. A `human retry` of a person's saved intent is refused too. The refusal names no override. An agent session is any registered agent marker or harness session variable in the environment, not only the person-guard markers: `HERMES_SESSION_ID`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_PID`, `CODEX_SESSION_ID`, `ANTIGRAVITY_CONVERSATION_ID`, opencode's session variables, and `CODEX_THREAD_ID`, which was not a person-guard marker before. If your shell inherited one of these from an agent, unset it or use a clean shell. `--operator` from a plain shell still overrides Herdr reporting an agent in the pane and a seat with a connected agent binding. Operator repairs are unchanged.

## v3.2.1

Fixes only; no store schema or peer wire change.

### Fixed

- **Codex sandbox guidance covers only herdr-threads.** The skill and the Codex hook guidance told Codex to keep every other command sandboxed and never enable networking, which overrode project instructions for host-visible work. They now say herdr-threads needs host access and that other commands follow the agent's usual policy. An existing Codex session sees the new hook text at its next session start, resume or compaction.
- **The Claude mod no longer queues a wake behind a prompt the engine already holds.** Between your Enter and the turn start, and between a turn end and a queued prompt, the mod queued a `wake up` that ran as an extra empty turn. It now holds only the wake (messages still go into the session at once), waits 0.5 s after a turn end, and releases the hold after 120 s of an empty prompt box with no turn.

## v3.2.0

Minor release: a new harness. No store schema or peer wire change.

### Changed

- **`follow` and human `read` name an agent `workspace/tab/pane`.** An agent author reads `project/tryout/alice`: the workspace and tab labels (else their IDs) and the pane label, left out for an unnamed pane (`project/tryout`). The seat ID is no longer part of the name. When the pane is named and its labels are shown unaltered (not clipped or escaped), the name also works as a `--seat SPACE/TAB/PANE` selector. Person seats and the bare seat ID shown without host labels are unchanged (ht-io66).

### Added

- **opencode.** An opencode session is a seat like Claude Code's: `herdr-threads setup opencode` installs an owned plugin and the skill under opencode's config directory, the plugin enrolls each top-level session at its first prompt, puts message bodies into the session as hidden messages and wakes an idle session itself, and `launch` / `handoff --kind opencode` start it. `doctor` reports a plugin that never loaded. Limits are in the [opencode guide](integrations/opencode/README.md#limits) (ht-vxdp).
- **`follow --show-ids`** (also `read --follow --show-ids`) shows each author's pane ID and seat ID on a second line under its name; a seat on another machine shows its seat ID only (ht-io66).

## v3.1.2

Fixes only; no store schema or peer wire change.

### Fixed

- **`handoff --kind hermes` launches.** A Hermes plugin API or profile that the prelaunch check cannot recognize now marks the launch unverified instead of refusing it, and an automatic `handoff --new-tab` no longer demands `--new-thread` for Hermes. On a Herdr host without the agent-start process hint the launch starts without it and reports `process_hint: host_unsupported` (ht-smum, ht-fr7c). A literal `--new-tab --kind hermes` has not yet been run live.
- **A Hermes session in a new pane can send.** `setup hermes` adds `HERDR_PANE_ID` and `HERDR_ENV` to the profile's `terminal.client_env_passthrough` (merge only, reported by `setup-status` and `doctor`), and the bridge gives each gateway session's tools its own pane, so a shared gateway started from another pane no longer attributes a session to the wrong seat. A running gateway needs no restart. Other harnesses' session variables inherited by the gateway are unset for Hermes tools (ht-oteb, ht-yon1).
- **An idle Hermes session wakes when Hermes is the pane's own program.** A harness `exec`ed as the pane's root process is now a composer match for the idle wake (ht-l1rr).
- **Setup text is clear to agents.** A bare `setup-status` names the command to run instead of reading as "not installed", and the skill and Hermes's person gate say `setup` is the user's to run.

### Docs

- The README opens with a Quick start (a handoff, a p0 follow-up and a group weather channel); the earlier walkthrough moved to `docs/try-it.md`.

## v3.1.1

Fixes only; no store schema or wire change.

### Fixed

- **A restarted session no longer replays the seat's backlog.** A new session's binding starts past the seat's own sent messages and at the seat's furthest-offered notice, so it is no longer offered (or woken on) its own earlier sends and old warnings. A successor still gets sibling mail its predecessor had not read, and a still-open warning condition (an overdue receipt or invitation, an open unavailability) is offered to the new session once (ht-y3iv).
- **A launched agent that checks in before `launch` records it is no longer woken by its own sends.** `launch` recorded a `managed_launch` placeholder beside the agent's own session binding when the agent's check-in won the race; the placeholder never read mail, so each of the agent's own p0 sends woke it with `attention pending` and an empty `inbox`. The launch now records no placeholder when the started process already holds a session binding (ht-t17l).
- **Setup and the daemon survive a workspace pause and resume.** A volume that keeps its inodes but comes back with a new device number (a paused and resumed Linux cloud workspace, a macOS reboot) no longer makes `setup` refuse its own config lock as another setup's, and a dead daemon's socket on it reads as "daemon not running" (exit 3) instead of "socket pathname was substituted"; `daemon ensure` reclaims it as before. No client takes the daemon's owner lock (ht-1nva, ht-x772).
- **A stuck unresolved seat no longer silences liveness for its whole host.** The liveness worker again judges a host's resolved seats once the host has reconciled its current boot, so a dead session beside a live one is disconnected and the seat becomes wakeable again. A process-exit verdict now waits for a capture of the host begun after the process was read dead, so a Herdr restart never disconnects through the worker. A wake to a seat with several agent processes passes when Herdr reports the agent idle with an empty composer (ht-hrbx, ht-esl). Accepted limit: dead sessions of a Herdr server that never comes back stay connected until a server publishes again.
- **Store deadline storms after subagent starts are gone.** Enrolling a binding (each Claude subagent) seeded its display marks with a query that scanned every message of every joined thread against every cursor, holding the store writer for seconds on large shared threads, so sends ended `unknown_outcome` and mod-channel passes failed. It now runs in milliseconds (ht-6oev).
- **A check-in offer's inbox continuation works on instances with more than 100 threads.** Its continuation is the plain `inbox` when the offered page stopped without reaching every pending row, and a complete offer no longer re-presents every turn (ht-2alm).
- **An origin's attention for an already-carried notice no longer points at an empty inbox.** When an overdue warning about your own ACK request is the only thing pending, the attention reads `herdr-threads: see notice <id>` instead of the inbox hint (ht-0n3b).

## v3.1.0

One-way store upgrade to node schema 17 (migrations 0016, graph clone identity, and 0017, the kept claim's kernel boot). Binaries before 3.1.0 refuse an upgraded store; `install.sh` and `herdr-threads update` back it up first. Restart the daemon after upgrading. A service client built on 3.1.0 registers `service_session_v3`, which an older daemon refuses, so upgrade the daemon first. Peer wire: two new replicated seat facts, `seat.retired_reversible` and `seat.unretired`; a 3.0.x node parks them and shows such a seat live until its final retirement.

### Added

- **Continuity keys.** A launcher sets `HERDR_THREADS_CONTINUITY_KEY` on the agents it starts, and a registered service reserves the key (optionally binding it to an existing seat). A keyed check-in reattaches its unresolved seat after a restart; a conflicting one holds the pane and raises an alert (`ContinuityAlerts`) instead of creating a second seat. `seat inspect` shows the key.
- **Reversible retirement.** Closing the pane of a keyed seat retires it reversibly: peers see it retired, its memberships stay, and its receipt deadlines are frozen. The key's owner can `UnretireSeat` (the seat waits, unresolved, for its keyed agent) or `FinalizeRetirement`. `seat inspect` shows `retirement_state: reversible`.

### Changed

- **Live handoff keeps every pane seat.** Seats with no agent, an exited agent or only a managed launch reattach after `herdr update --handoff` from the pane's surviving shell (pid, start time, session, tty, kernel boot).
- **Seats whose pane never comes back retire.** An unresolved seat whose pane is absent after a Herdr restart retires after 10 observed minutes, reversibly when it holds a key.
- Process-continuity fingerprints carry the kernel boot id, so a reboot never passes for a live handoff.

### Known limits

- Real-Herdr qualification did not cover a cold restart with a client attached: the stand-in agent cannot make Herdr record a resumable session. Reattaching a resumed session is covered by the C1 suites.

## v3.0.0

Breaking peer wire change: a remote handoff needs both machines on 3.0.0 (capability `peer.handoff.v1`); a 2.x peer is refused with an upgrade error, with no two-step fallback. One-way store upgrade to node schema 15 (migration 0015, atomic remote handoff). Binaries before 3.0.0 refuse an upgraded store; `install.sh` and `herdr-threads update` back it up first. Restart the daemon after upgrading, and run `herdr-threads update --setup` so the skill refreshes.

### Changed

- **A remote handoff is one signed request.** The target machine writes the 1:1 thread and the task message before the agent starts, so a launched agent always has its task. `--summary` is required for a remote handoff; `--profile-dir` (absolute, on the target) works for a new tab or terminal there and is refused for an existing pane. `--thread`, `--new-thread`, `--goal`, `--thread-name`, `--topic` and `--invite-deadline` are refused for remote handoffs, and `--deadline` is at most 6 days.
- **The sender's machine owns a remote handoff's ACK deadline** and warns even while the target is offline (an alert when the target never answered). Unanswered requests are re-sent when the link comes back and expire after 6 days; `peer list` shows failed and expired handoffs.
- **Handoff prompts are one line** on every host, local and remote: `<summary> — from: <name> (<id>)`.

### Fixed

- Opening a store no longer slows down with each schema migration.

### Known limits

- A 2.x node that replicates a 3.0.0 handoff message holds it as failed until it is upgraded and the fact is replayed (`sync unapplied`).
- If the target machine crashes after writing the handoff message but before the agent starts, the message stands in the thread with no agent; the sender's deadline warning still fires.

## v2.9.0

One-way store upgrade to node schema 14 (migrations 0013, host environments, and 0014, the binding's locator host). Binaries before 2.9.0 refuse an upgraded store; `install.sh` and `herdr-threads update` back it up first. Restart the daemon after upgrading: an older daemon refuses named and terminal seats. Run `herdr-threads update --setup` so the skill, the Claude mod and the Hermes bridge refresh. Peer wire: two new capabilities, `seat.terminal_sites_v1` and `peer.launch.terminal.v1`; older peers work without them. See [Outside a Herdr pane](docs/environments.md).

### Added

- **Named seats outside Herdr.** `HERDR_THREADS_SEAT_NAME=<name>` gives a process a durable seat, on a machine with or without Herdr; the same name is the same seat across sessions. `HERDR_THREADS_SEAT_READONLY=1` reads without acknowledging; `seat retire --self` ends a name. Install works without Herdr.
- **tmux wake for named seats.** An idle Claude or agy named seat inside tmux is woken in its pane, never over typed text.
- **herdr-core terminals.** Agents in `hc` terminals and Herdr desktop app panes get seats and message like pane seats.
- **launch and handoff onto a core:** `--new-terminal`, `--new-tab LABEL --space SPACE`, and `--new-terminal --space @MACHINE --cwd DIR` on another machine.

### Known limits

- A named seat without the Claude mod or tmux, and any herdr-core seat without the mod, has no idle wake: ACK requests arrive on its next turn and the sender sees `wake=no_wake` once.
- A core started with `ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN` or `OPENAI_API_KEY` in its environment passes it to every launch in that core.
- A launch requested by another machine with no profile starts the harness in its default mode.

## v2.8.4

No schema or peer wire change (node schema stays 12). No setup re-run is needed.

### Fixed

- **A resumed idle agent wakes again.** When an agent's process exits and is resumed (for example `codex resume`), the resumed session runs no hooks until its first turn, so its seat had no connected binding and urgent messages never woke it. The seat's last binding, if it was ended by a process exit, now receives the ordinary content-free wake for items at or under the seat's threshold, only while Herdr reports that pane's agent as the same harness and idle (TRUST-POLICY A4/A8, wake prompt only: no seat, binding or receipt change, and no soft-deadline pokes).
- **One persistently refused reconciliation step no longer stalls a host.** A pass now completes past a transition refused for the same seat, action and reason on 3 consecutive passes, unless it is an unresolve. Held panes lift, kept claims decide and live-handoff recovery runs for the other seats (TRUST-POLICY C2).

## v2.8.3

No schema or peer wire change (node schema stays 12). No setup re-run is needed.

### Fixed

- **New panes get a seat again when one seat's reconciliation keeps failing.** A seat whose open binding had been reopened in place was read from the wrong binding row, so reconciliation refused it as stale on every pass. The pass never completed, so every new pane on that host was told to retry and never got a seat. Reconciliation now reads the open binding first, then the most recently ended one. While reconciliation lags, a session that no seat could claim enrolls normally instead of waiting (TRUST-POLICY "Startup enrollment").
- Each refused reconciliation transition is logged with its seat and reason (rate-limited), and `daemon health` names the most-refused seats with a true count of the rest. Transient refusals from a superseded publication are not listed.
- **Tests:** the peer stdio non-blocking test no longer counts the daemon's start against its 5 s timeout.

## v2.8.2

One-way store upgrade to node schema 12 (migration 0012 rebuilds `allocation_decisions` for the new rebind kind). Binaries before 2.8.2 refuse an upgraded store; `install.sh` and `herdr-threads update` back it up first. No peer wire change and no setup re-run needed.

### Fixed

- **Seats survive a Herdr live handoff** (`herdr server live-handoff`, `herdr update --handoff`). The successor server reallocates terminal ids, so every seat used to go unresolved and idle agents could not be woken until their next turn. After each reconciliation pass the daemon now rebinds a seat when its agent process is provably the same: the bound process is alive with the same start time and is the pane's shell, or in that shell's session on its controlling tty. The new provenance is `structural_process_continuity` (TRUST-POLICY C1/C2). Person seats, managed launches and harnesses under tmux/screen/setsid still need re-init, as before.
- A named Herdr session (`HERDR_SESSION`) resolves the plugin state dir and registry from the XDG home without an extra `herdr` call, as Herdr itself does.

## v2.8.1

No schema or peer wire change (node schema stays 11). Restart the daemon after upgrading (`herdr-threads daemon stop && herdr-threads daemon ensure`) so handoffs can use the summary prompt; an older daemon keeps the previous launch prompt.

### Changed

- **A launched handoff starts with a one-line summary prompt.** A new tab or pane started by `handoff` gets `Handoff: SUMMARY — full task in thread ID ...` as its first prompt, so the session shows its purpose in the TUI; the full task arrives as the thread message through normal delivery. The previous herdr-threads how-to and routing text are gone (about 1.1 KB down to about 240 B).
  - `handoff --summary TEXT` sets the summary: one line, up to 200 bytes, no backticks or control characters. Without it, a `--goal` that fits is used, else the prompt names only the thread and the sender gets a one-line hint.
  - The handoff body itself still never appears in the launch command line or reports.
  - `--summary` is refused with `--existing` and for another machine.
- Lifecycle check-ins no longer print the handoff routing-match rule (76 bytes fewer per check-in).

### Fixed

- The daemon no longer inherits the spawning pane's pane-scoped Herdr variables.
- The plugin manifest drops the `[[build]]`/`[[startup]]` `id` keys Herdr never reads.
- The guarded process-hint refusal and the Hermes README no longer claim which Herdr releases support the hint.

## v2.8.0

One-way store upgrade to node schema 11 (migration 0011: the `sync_forgotten_nodes` and `sync_link_events` tables). Binaries before 2.8.0 refuse an upgraded store; `install.sh` and `herdr-threads update` back it up first. There is no peer wire change, and no setup re-run is needed. After upgrading, restart the daemon (`herdr-threads daemon stop && herdr-threads daemon ensure`) to use the new peer commands. This is the first release that 2.7.0 installs can take with `herdr-threads update`.

### Added

- **`herdr-threads peer prune`** forgets dead peer nodes of one host.
  - **What counts as dead:** a node that has been unlinked and silent for 7 days, has no fork or clone evidence, and that nothing a kept node references depends on.
  - **Dry run** by default. `--list` reviews the candidates and `human peer prune --yes` applies.
  - **Nothing is deleted.** Forgotten nodes leave `peer list`, `sync status`, `sync unapplied` and `@MACHINE` addresses, and their logs are no longer pulled.
- **`herdr-threads human peer unforget NODE [--yes]`** undoes a prune for one node. A forgotten node that links to this node directly again is unforgotten automatically; relayed contact does not count.
- **`herdr-threads peer events`** lists past link events (up, down, dial_failed, not_installed, stopped, unforgotten), newest first and paged. A link flapping within 60 s collapses into one row per state.

### Changed

- `peer list` and `sync status` show `err=` only for a current error, never on a healthy link. Past errors are in `peer events`.
- A new CLI talking to an older daemon refuses `peer prune`, `peer unforget` and `peer events` with one line naming the daemon's version and the restart command.

### Fixed

- **Tests:** the wake e2e driver detects a turn end even when the model glues text after BUSY-DONE or EOT-DONE, and a wrapped prompt can no longer pass for the turn end.

## v2.7.0

No schema or peer wire change (node schema stays 10). `herdr-threads update` needs an installation made by this release's installer or later, so install 2.7.0 itself with `install.sh`.

### Added

- **`herdr-threads update` (`ht update`).** Upgrades an installation made by `install.sh` in one command.
  - **Release:** it resolves the latest release, or `--version`, through the GitHub releases API and refuses older ones.
  - **Verification:** the archive must match both SHA256SUMS and the API's asset digest. Its VERSION, TARGET and executable are checked.
  - **Install:** it runs that release's own `install.sh` against the verified files. Backup, daemon stop and replace, swap and setup are the installer's.
  - It replays the installer's recorded opt-outs and never prompts, so an agent can run it when asked.
  - **Rollback:** it keeps the previous package as `<install dir>.prev`. A failed update is rolled back automatically while every store schema is unchanged. After a migration, it prints the backup and the restore steps instead.
  - `--dry-run` shows what would change, and `--check` checks now. An interrupted update is finished by the next one.
- **Update notice.** An installer-managed daemon checks once a day for a newer release. Text commands then show one line, at most once a day per caller: `[herdr-threads] X.Y.Z available: herdr-threads update`.
  - It never appears in `--machine`/`--json`, hook or delivery output, and never for subagents.
  - Turn it off with `"update_check": "off"` in settings.json or with `HERDR_THREADS_OFFLINE=1`. `doctor` shows the check's state.
  - A settings.json that sets `update_check` makes releases older than 2.7.0 refuse to start, so remove the key before installing an older release by hand.

### Changed

- The release archive includes `scripts/install.sh` (14 files).
- The installer records `--bin-dir`, `--no-herdr`, `--without-permissions` and `--no-aisw-profiles` in its marker on every run. `--uninstall` also removes `.prev` and update's lock, journal and logs.

## v2.6.4

No schema or peer wire change (node schema stays 10), and no setup re-run is needed.

### Fixed

- **The daemon starts again after a macOS reboot.** macOS can renumber the APFS volume's device across a reboot. When it did, every client and `daemon ensure` failed with "socket pathname was substituted" until `endpoint.json` and `daemon.sock` were removed by hand; one laptop was down for 12 hours.
  - `daemon ensure` and the startup hook now reclaim that dead boot's socket. They do so only when its inode still matches, it is a private socket of this user, and nothing answers on it.
  - Any other mismatch is still refused. The error now says how to recover: run `daemon ensure`, remove `endpoint.json`, or stop the live process named by its pid.
  - A state directory shared across kernels, such as a VM or container shared folder, is documented as unsupported.

## v2.6.3

No schema or peer wire change (node schema stays 10), and no setup re-run is needed.

### Fixed

- **A refused operator command no longer leaves a pending intent behind.** When the daemon definitively refuses a `human ... --operator` command, the CLI now discards that command's local intent file. Examples are `thread_not_orphaned`, or Herdr reporting that the named pane does not exist. Cooperative commands already worked this way. Before, each refusal stayed in `pending-ops` forever: a timer that retried a refused operator invite every two minutes left about 2,800 of them on one node. An unknown outcome or a transient refusal still keeps the intent for `herdr-threads retry`.

### CI

- Both macOS targets build in one CI job, so a run needs one fewer hosted macOS runner.
- The sync_link backoff test reads the backoff recorded in the dial target instead of sampling a millisecond-long state.

## v2.6.2

No schema or peer wire change (node schema stays 10), and no setup re-run is needed.

### Fixed

- **`send` no longer fails with `intent allocator lock timeout`.** On a node with thousands of retained intents, every hook turn read every intent file while holding the journal's allocator lock. Under load, a `send` waiting for that lock then gave up after 1 s. Hooks now read intent files outside the lock, which holds the lock for a few file operations however many intents exist.
- **The installer accepts symlinked Codex `skills/` and `rules/`.** When an aisw Codex profile's `skills/` or `rules/` is a symlink to another root, `install.sh --setup` reports it as `shared (shared via symlink; managed at <real file>)` instead of failing and exiting 3. This holds even when the profile kept an ownership record from before the link existed.
  - The record of the root that actually holds the file decides, whatever the directory order.
  - If that record reads edited or interrupted, the profile is not reported as shared.
  - Nothing is ever written through the link.

### Tests

- Fixture budgets are taken per call, and the topology fixtures wait for the daemon's own reconciled epoch.
- The FIFO-reader probe replaces a 3 s clock in the task51 tests.
- The golden_surfaces fixture has the same readiness and budget fixes.

## v2.6.1

No schema or peer wire change (node schema stays 10). The agent skill text changes. Installed skill copies are refreshed by setup, so install with `--setup` (or run `herdr-threads setup` afterwards).

### Fixed

- **No wake for an item already handled.** A wake reserved for an ACK request or invitation is no longer typed if the item was ACKed or accepted while the wake was in flight.
- **A lowered threshold is respected.** A wake for a delivery row is no longer typed if the seat's nudge threshold was lowered while the wake was in flight and no longer admits the row.
- **No false warning on new tabs.** `handoff --new-tab` no longer sends the sender a `recipient_unavailable` warning for its own bootstrap message while the launched agent starts. A launch that never checks in still shows up as an overdue warning when the bootstrap ACK deadline passes.
- **`seat list --label` matches local seats.** The label filter now also matches this machine's own resolved seats by their current workspace, tab or pane label. Previously it matched remote seats only.
- **Sync resync keeps the running store.** After `sync resync`, a daemon start that loses the election no longer moves the store aside. Moving it pulled the store out from under the winning daemon (attempt to write a readonly database at journal open) and overwrote the `orig/` backup.
- **No false HostUnavailable.** A first claim racing another first claim on a newly attached Herdr server no longer fails with HostUnavailable.
- **Wake refusal reasons survive a failed pass.** `daemon.log` still records a wake refusal when the wake pass then fails.

### Changed

- **Relayed user statements.** The agent skill now treats a statement that a message attributes to the human user (`[human]`, `[relays user]` or stated plainly) as the user's own words, without asking the user to repeat it. Senders claim that the user said, approved, confirmed or asked for something, and use `--relays-user`, only for what their own user explicitly said in their session. TRUST-POLICY.md records this as an accepted limit.
- The skill no longer explains `warning: SEAT wake=no_wake`, because no shipped harness can trigger it. The warning and the doctor row remain as a diagnostic.

### Tests and CI

- CI runs the test suite in six shards (was five).
- About twenty load-sensitive tests are fixed at their root cause: fixed wall-clock windows, fixture races and early reads of lazily projected rows.
- The wake e2e:
  - reports Codex 429 throttling distinctly;
  - fails fast with `auth rejected` when a harness rejects its credential at startup;
  - sets the Hermes `client_env_passthrough` in its scratch profile.

## v2.6.0

One-way store upgrade to node schema 10 (migration 0010, table `peer_requests`). Older binaries, 2.5.0 included, then refuse the store. The installer backs it up first; pass `--no-backup` only if you have your own. The peer wire gains two capability-gated frame uses: `addr_resolve` with a check target (cap `addr.check.v1`) and the `launch_request`/`launch_reply` pair (cap `peer.launch.v1`). Both are sent only to peers that advertise them, so an older peer refuses a remote handoff or launch by name instead of misreading it. No setup re-run is needed.

### Added

- **Hand off into a seat on another machine.** `handoff --existing --seat S` accepts a seat on another machine: an exact seat ID, `SEAT_ID@MACHINE` or `PATH@MACHINE`.
  - The thread, invitation, task and ACK request stay with the sender's node, and the recipient's machine delivers them as it delivers any send.
  - Before authoring, the CLI asks that machine whether the seat can take a handoff now, and refuses if it can't.
  - If that machine can't answer, the handoff goes ahead on the replicated view with a stderr note.
- **Launch agents on another machine.** `launch --pane PANE@MACHINE`, `handoff --pane PANE@MACHINE` and `handoff --new-tab LABEL --space SPACE@MACHINE --cwd DIR` ask that machine to launch the agent there.
  - The machine decides against its own view and records the request before acting. It runs its own binary with a scrubbed environment, and a new tab's label ends in `[from <tag>]`.
  - A rerun after a dropped link resumes the same request and never launches twice. A remote handoff then continues as `handoff --existing --seat <launched seat>`.
  - A restarted machine fails its running requests and never resumes them.
  - `daemon.log` and `peer list` (`peer_launches=N last=STATE:ID`) show peer-requested launches per node.
  - Any linked node can launch agents on this one. TRUST-POLICY.md records this as an accepted limit equivalent to ssh access between the two machines.
  - `--harness-binary`, `--name` and `--profile-dir` are refused for a remote launch.
- **Wake refusal reasons in `daemon.log`.** A wake the daemon refuses logs `lane wakes: refused SEAT (CHECK): DETAIL`, rate-limited per seat and check.

### Changed

- In `launch` and `handoff`, an `@` in `--pane` or `--space` always names a machine. To name a local pane whose label contains `@`, pass its pane ID.
- `handoff --existing --pane PANE@MACHINE` is refused; use `--seat` instead.

### Fixed

- **Tests.** `two_nodes_link_and_converge` waits for two-way convergence (a CI flake).

## v2.5.0

No schema change (the store stays at node schema 9). The peer wire gains one capability-gated frame pair (`addr_resolve`/`addr_resolved`, cap `addr.resolve.v1`), which is sent only to peers that advertise it. No setup re-run is needed.

### Added

- **Seat addresses on other machines.** Seat arguments (`--seat`, `--require-ack`, and the seat argument of `seat inspect`, `rebind` and `retire`) accept a trailing `@MACHINE`, for example `--seat 'office/main/claude@laptop'`.
  - The named machine resolves the name against its own live Herdr view, and the command then runs as if it had been given that seat's ID.
  - A machine is named by its node uuid (or an 8+ hex prefix), its tag, or its host name (or the host name's first DNS label).
  - A name that matches more than one machine is refused, with the matching node uuids listed so you can pass `@<uuid>`.
  - A known machine that can't answer is refused, never resolved locally instead.
  - A local label that contains `@` keeps working unless its suffix names a known machine. In `path:` names, `\@` is a literal `@`.
  - `peer list` shows each node's host name (`host=`), the name `@MACHINE` matches.
  - Not yet covered: remote `--space`/`--tab`/`--pane` and remote launch or handoff.
- **The installer backs up the store before an upgrade.** Before an upgrade replaces anything, the installer backs up the daemon store (the store, `node.key` and `node.json`, integrity-checked) into `~/.local/state/herdr/plugins/herdr-threads-backups/`.
  - It prunes older backups there, keeping the newest 3 and the newest per store schema.
  - A failed or impossible backup stops the install. That includes a symlinked or unreadable store. `--no-backup` skips the backup.
  - A manual pre-upgrade backup is no longer needed for a default install. Earlier `herdr-threads-pre-v*-backup-*` directories are left alone; remove them by hand.

### Fixed

- **No wake prompt for a p0 the busy turn already got.** An agent whose busy turn already received a p0 item no longer gets a wake prompt for it when the turn ends. The wake re-checks that it is still owed right before typing.
- **Log line before Health.** When a background lane fails, its `daemon.log` line is written before Health reports the lane degraded.
- **Harness-neutral help.** `--help` and agent-facing CLI text no longer name one harness's hook mechanisms or internal design references. `--agent-id`, which the harness integrations insert, is hidden from help but still accepted. `scripts/check-harness-neutral` and a test that renders every help page keep it that way.

## v2.4.3

No schema or peer wire change, and no setup re-run is needed.

- **The installer leaves the installed executable running.** During an upgrade, a hook or the Claude mod's watch could restart the daemon from the old executable between the installer's stop and its link update, so the old version kept running until a manual `daemon stop` and `daemon ensure`. The installer now checks every live daemon's version and executable. It replaces any daemon of this installation that a client restarted from the old executable, at most four times, and claims success only when the installed executable runs. A daemon from another installation, such as a dev checkout, is reported and left alone.
- **Stale discovered dial targets are dropped.** A target found from a `herdr --remote` process that never linked is now removed once that process is gone, so a one-off client is no longer dialed forever. Herdr's own test harness was one such client: blacky dialed the target `test-only` for days. Targets you added explicitly, machine targets, forgotten targets and targets that ever linked are kept.
- **Clearer sync link logs.** A link-down line shows wall time and roughly how long the host was suspended when the two differ, so a Mac that slept no longer looks like a link that lasted 5 s. A link that came up and then ended now logs `link ended after N s, redialing` instead of `dial failed`.
- **Release gate on Linux.** The package lifecycle validation and its Herdr pin test now run on Linux x86_64 and aarch64 as well as macOS.
- **Tests.** Doctor's observation budget scales for loaded test runs, which fixes a flaky doctor golden test.

## v2.4.2

One-way store upgrade to node schema 9 (migration 0009, table `restored_pane_watch`). Older binaries, 2.4.1 included, then refuse the store, so back up the state directory first. No peer wire change, and no setup re-run is needed.

- **Unresolved seats retire when their pane is closed.** A seat left unresolved by a Herdr restart used to stay unresolved forever after its pane was closed, along with the restore hold it kept. Such a seat now retires on its own once all of these hold:
  - the pane the current recovery baseline held at its address has been seen closed by a later coherent snapshot of the same Herdr instance (neither the address nor that pane's terminal shown);
  - no claim of its session rebinds it and none is kept;
  - 10 minutes of observed closure have passed. Closure time counts only while reconciliation is caught up, and each absent pass adds at most 30 s, so suspend, clock steps and downtime don't shorten the grace.

  The seat then retires as pane-closed, with `restored_pane_closed` recorded as its closure evidence, and restore holds lift once no unresolved seat remains. TRUST-POLICY C2 states the rule and its accepted limits. One of them: a session resumed by hand in a different pane, which makes no claim within those 10 minutes, loses its seat.
- **Not covered:** a closure no daemon of this release observed, such as a pane closed before the upgrade or while the daemon was down, still needs an operator retirement.

## v2.4.1

One-way store upgrade to node schema 8 (migration 0008, table `kept_continuity_claims`). Older binaries, 2.4.0 included, then refuse the store, so back up the state directory first. No peer wire change, and no setup re-run is needed.

- **Seats survive Herdr restarts.** After a Herdr server restart, each seat became unresolved, and an idle resumed session never got it back: recovery needed a turn hook, and a seat with no binding cannot be woken. Now:
  - An idle Claude session with the mod reclaims its seat through its own watch (a same-session C1 claim) within one watch backoff, about 30 s.
  - The daemon keeps a resume claim that arrived while Herdr or reconciliation was not ready, up to 256 claims for at most 1 h, and decides it after the next reconciliation pass.
  - If a process later resumes another seat's session, its newer claim supersedes the older one.
  - The daemon now starts in its own session, so it no longer dies with the Herdr pane that started it.
  - TRUST-POLICY C1 is amended to cover watch claims and kept claims, plus three accepted limits. One of them: an idle hooks-only session whose resume reached no daemon still waits for its next turn or an operator rebind.
- **Doctor names the right repair for unresolved seats.** A seat unresolved by a new Herdr incarnation is told it reattaches on its session's next turn or by `seat rebind`, instead of "reconfirms when a coherent snapshot shows its pane again", which holds only for host invalidation (231 bytes for a 1-digit count, 250 at most).
- **Fork convergence.** A node whose own log forked could miss the tail of its lost branch past the fork proof until the link was re-established. It now probes the peer heads it remembered as branch tips (signed `TipProof` path, no wire change).

## v2.4.0

One-way store upgrade to node schema 7 (two new tables: `sync_peer_status`, migration 0006; `remote_seat_origin` and `remote_seat_status`, migration 0007). Older binaries then refuse the store, so back up the state directory first. The peer wire gains two capability-gated frames; peers of earlier releases see unchanged traffic apart from the new capability strings in our hello.

- **Node status.** Link liveness is not node health: the link answers pings itself, so a peer whose coordinator or store is wedged used to read as linked. `peer list` now adds one row per known node: `node TAG linked|stalled PARTS|reachable seen=AGE app=AGE ...` or `node TAG unreachable since TIME|never`, then `v=VER rx=HAVE/HEAD tx=ACKED/HEAD` (40-99 bytes). A direction with pending work and no progress for 120 s is `stalled`; an unreachable node keeps its last-known version and positions. The peer's daemon version comes from a new `node_info` frame (cap `node.info.v1`). `sync status` link rows add `since`, `last_rx`, `app_rx`, `subs`, `peer_lag` and `stalled=` (about 45-58 bytes). Diagnostic only: no link, rank or dial decision reads it.
- **Seat directory.** Each node publishes advisory status of its own seats (presence busy/idle/offline, harness, last activity, workspace/tab/pane labels) to linked peers on a new `seat_status` frame (cap `seat.status.v1`). `seat list` shows every known seat, one compact row `SEAT TAG STATE HARNESS last=AGE[: WS / TAB / PANE]`, with filters `--node`, `--on MACHINE`, `--harness`, `--label` (remote seats' labels) and `--local`; `thread participants`/`show` add a remote seat's state and its labels, and `seat inspect` a `directory:` line. A seat whose home node is unreachable reads `unreachable since T` with its last-known labels, never a stale presence. Remote status is the home node's advisory word, never authority (TRUST-POLICY N13). The skill gains one paragraph (~480 bytes, once per session); no delivery, hook or check-in text changes.
- **Timestamped daemon log.** Every `daemon.log` line starts with its UTC time (`YYYY-MM-DDTHH:MM:SS.mmmZ `, 25 bytes), the daemon's own lines and child output included.
- **Tests and CI.** The Ed25519 crates build optimized in dev and test profiles (a fact's signature took ~5 ms unoptimized), and CI runs the suite in five slices instead of four, which puts every slice back under the 300 s budget.

## v2.3.3

Re-run `herdr-threads setup hermes` after upgrading. No node schema or peer wire change.

- **Hermes gateway sessions stay connected.** Hermes 0.22.1+: sessions in different panes of one gateway no longer disconnect each other; each pane keeps receiving its own mail (a gateway session now lives as long as the gateway process, TRUST-POLICY A4).
- **Hermes idle wake.** Hermes 0.22.1+: an idle Hermes session is woken by p0 items, invitations and ACK requests, typed into its own pane's composer; senders no longer see `wake=no_wake` for Hermes seats (TRUST-POLICY A4, pane-scoped match for gateway harnesses).
- **Tests.** A fixture race in the mod-delivery suite no longer types a wake for already-read mail under load.

## v2.3.2

Re-run `herdr-threads setup codex`, `setup claude` and `setup hermes` after upgrading: the Codex and Claude hook contracts changed (new Codex `Stop` hook, Claude `UserPromptSubmit` hook, every-tool `PreToolUse` matcher) and the Hermes bridge changed. Until then the installs are reported stale. Codex asks to re-review its `pre_tool_use` and new `stop` hooks in `/hooks`; until then those hooks stay untrusted and do not deliver (`setup-status codex` still shows `trust_recorded: true`, which only checks that a hash exists). No node schema or peer wire change.

- **Delivery at every tool call.** Codex and hooks-only Claude deliver pending messages mid-turn at every tool call (every-tool `PreToolUse`: Codex `apply_patch`, MCP and `spawn_agent`; Claude Read, Edit and MCP), not only at Bash. A tool payload over the 64 KiB parse bound (up to 16 MiB) is read without its tool input and still counts as a delivery point. The attention mark no longer moves backwards under concurrent tool boundaries (which could re-show digest text).
- **Codex end-of-turn delivery.** An urgent item (priority at or below the nudge threshold, an ACK request, an invitation or an actionable warning) that arrives after a turn's last tool call is delivered in the same turn through a `Stop` hook continuation, at most once per turn, instead of an idle wake. A non-urgent item never continues a turn. Accepted limit: if another Codex `Stop` hook returns `continue:false`, Codex discards our continuation after its rows were completed, so they go unseen and their idle wake is withheld (TRUST-POLICY).
- **Hooks-only Claude delivers at turn start.** A `UserPromptSubmit` hook delivers the page, so a woken Claude without the mod gets the content-free `herdr-threads: wake up` and needs no `inbox` call.
- **Styled composer read.** The native wake reads the pane with styles: Claude's dim prompt suggestion and placeholders count as an empty composer, so an idle hooks-only Claude wakes (and soft-deadline pokes reach it) with suggestions on; a mix of dim and other styles refuses (`Claude composer text mixes dim and other styles`). Where Herdr serves no styled read, the plain read stands. Separately, Codex's `/side` placeholder now counts as empty.
- **Closed-loop wakes.** A native wake the session never acts on before its retry is recorded `wake=unreceived` and not retyped until the session is heard from or a newer item arrives. An agy wake left unsubmitted in the composer is cleared when the composer holds exactly the wake text.
- **Claude mod.** Waking items for a busy session also ride a failing tool's result, settled once the model's next request shows it read them, and a failing last tool call no longer holds the next wake for 120 s (a user reject still does). An append-delivered message's ACK records the transcript row Claude Code stored for it (`row` in the receipt's ACK observation); older daemons and CLIs fall back to the row-less ACK.
- **Sender-visible wake outcome.** A priority-0 send (ACK request, `--nudge`, invitation) to a seat whose harness cannot be woken (today Hermes) prints one `warning: SEAT wake=no_wake` line, once per sender and seat; `doctor` lists seats a wake cannot reach (`no_wake`, `unreadable`, `focused`).
- **Pending-count line.** An agent with no hook or channel delivery (plain-CLI or managed-launch Codex) sees `[herdr-threads] N pending: herdr-threads inbox` (46 bytes for one digit, plus routing flags) on top of its other text commands while unread mail or lazy rows wait. Read-only; never on `inbox`, `accept`, check-ins, machine output or subagents.
- **Unsupported agent harnesses are refused.** Pi and OpenCode agents (`PI_CODING_AGENT`, `OPENCODE`) are refused as unsupported agent harnesses instead of being attributed as persons; `human me init` refuses them (its help lists the markers), and the refusal names the way out for a person's shell.
- **Fewer static bytes.** Codex hooks send the fixed herdr-threads guidance on lifecycle check-ins and after compaction only, instead of on every delivering hook (about 1.9 KB less per delivery). The skill's bare-wake rule now recognises the hook-delivered `herdr-threads inbox rows.` block, so a woken Codex or hooks-only Claude session no longer runs an extra `inbox`; agy's always-present guidance carries the same fallback line.
- **Hermes.** Each Hermes 0.22.1+ gateway session binds its own pane's seat (set `terminal.client_env_passthrough: [HERDR_PANE_ID, HERDR_ENV]` in the Hermes profile) instead of the seat of the pane that started the gateway; without the setting no gateway session is seated; start a new `hermes` session after setting it. A composer reader for the default Hermes TUI lands as groundwork for its idle wake, which still does not fire because Hermes runs its hooks in the gateway process, so p0 senders keep seeing `wake=no_wake` and launch notes no longer call the seat wakeable.
- **Toolchain and test tooling.** Rust 1.99.1, pinned in `rust-toolchain.toml`. The wake e2e gains a check that a woken hooked recipient runs no extra `inbox`, a Claude admission-row check, a per-session Codex guidance count, the Claude mod `busy-fail-send-ack` case, opt-in hooks-only Claude, end-of-turn, modal-hold, unreceived-wake and real-model agy cases, and gives Linux-mode Claude its credential through a private env file. agy test tooling runs on Linux x86_64 (bubblewrap sandbox, verified agy 1.4.6 download). Live evidence for Hermes 0.22.5, agy and the Claude mod holds is under `docs/evidence/`.

## v2.3.1

- **Handoff fixes.** The launch gate now re-derives the adapter's profile environment projection before every tab creation or retried launch and refuses a plan whose retained projection differs (ht-wnpv). The handoff lock waits up to 1 s for a transient descriptor copy from a concurrent spawn before refusing, which removes a `cargo test` in-process flake and leaves a really running handoff refused as before (ht-b5yq). The hook names a failed inbox page read on stderr with the budget and elapsed time; stderr only, no model-visible change (ht-0zcn, with a test race fix for `config5_resume_within_a_page_and_past_it`).
- **`handoff --model MODEL`.** A new-tab or pane handoff launch can choose the launched agent's model: the adapter maps it to the harness's own option (Claude `--model`, Codex `-m`), placed before the caller arguments and frozen with them in the launch plan, so retries and automatic completion launch the same model. The value is passed through, never checked against a model list or version; agy and Hermes refuse it before any effect, and `--existing` conflicts with it. Model-visible text: one `handoff --help` option line (82 bytes) and one skill sentence (213 bytes).

## v2.3.0

- **Peer wire carries entries of future layouts.** A new additive capability, `envelope.opaque.v1`, lets a node verify (prefix, hash, signature), store and relay journal entries whose signed layout it does not understand, byte-exactly: they are stored in the journal with their signed bytes and an empty projection and relayed, never applied, and the log stalls at that entry until a release that understands the layout promotes the entry in place (its projection is derived from the stored bytes) and the stalled successors apply. Entries are sent only to peers that advertise the capability and withheld from the rest, so they do not cross a node of any release before 2.3.0 (2.2.1 and older); an opaque entry over 384 KiB is refused and its log stalls on that node. HTJRNL01 and every existing frame are unchanged, and peers of releases before 2.3.0 see byte-identical traffic. One-way store upgrade to node schema 5, which rebuilds the journal to keep each entry's signed bytes (refused, leaving schema 4, if a stored entry does not re-encode to its hash); older binaries then refuse the store, so back up the state directory first. New `sync status` text, each only when non-empty: ` blocked=<text>` on a log row (about 210 bytes at most), ` parked_layout=<n>` on a log row (entries waiting for a layout; at most 24 bytes), ` cannot_promote=<n>` on a log row (entries whose promotion failed; at most 25 bytes), ` withheld_logs=<n>` on a link row (logs parked on that link because the peer cannot take their next, opaque entry; at most 25) and ` cannot_reissue=<n>` on a repair row (own-log opaque entries, and known fork-branch entries chained after an opaque fork entry, which are not re-issued; at most 24). See `docs/operations.md`, "Peer wire compatibility and opaque entries".
- **Wire compatibility checks.** Frozen 2.0.4 and 2.1.1 golden wire fixtures with a decode test (`scripts/freeze-peer-wire` writes them, append-only), a frozen 2.1.1 shadow decoder that every frame emitted toward a non-advertising peer must decode with, and `scripts/check-wire-compat`, a lint added to the per-change checks that rejects `deny_unknown_fields`, a wire field without `serde(default)` and an ungated new frame variant. No runtime change.

## v2.2.1

- **Coordinator skill guidance.** Coordinator sessions run `herdr-threads nudge-threshold 1` when taking the role, so default p1 messages (including informational updates) wake them while idle; other roles keep the default threshold 0. The skill no longer suggests `nudge-threshold -1` for coordinators and describes the p1 wake correctly. Skill text only.
- **Faster, steadier qualification.** Test, CI and release-process changes only, with no product behavior change: docs-only CI skipping, a single release failpoint proof, rust dependency caching, `scripts/release-qualify`, an 18-wide nextest run, and fixes for the apply-lane and multinode test flakes.

## v2.2.0

- **Same-seat sibling delivery.** A Codex `/side` can send to its parent and other sessions through a joined thread. Each binding receives its siblings' sends, excluding only its own `sender_binding_id`; author-seat mail creates no receipt or ACK obligation, and schedules wake work only for a connected receiving sibling. Other seats receive the usual delivery. Signed audiences retain the previous author exclusion for older peers. Fresh local sends gain sibling bookkeeping; old messages are not backfilled.
- **One-way store upgrade to node schema 4.** Publication triggers exclude the exact sender binding from pending views. Older binaries refuse the upgraded local store; the signed message wire shape is unchanged.
- **`seat inspect` shows the connected top-level binding.** The `open_binding` scalar preferred the newest row regardless of liveness, so it could print `cooperative_env_session` while the top-level row was `cooperative_top_level`. It now prefers a connected top-level binding, then any top-level, then other open rows. Display only; no authority change.
- **Exact binding details, opt-in.** `herdr-threads --json seat inspect SEAT --binding-details` (capability `seat.binding_details_v1`) adds `binding_id`, `native_session` and `provenance` to each `summary.bindings[]` row so a consumer can attest one exact session. It is a separate opt-in read: default inspection output and older decoders are unchanged.
- **Installer upgrade race.** The installer keeps the old executable to stop a daemon that a hook re-ensured between the stop and the binary swap, then verifies the live daemon's version and handshake against the installed binary and exits 3 if the restart or the check fails.

## v2.1.1

- **Daemon shutdown waits for its idle-exit monitor.** The idle-exit monitor thread was detached, so a stopping daemon could return while that thread still held the host session registry. It now joins with the other daemon workers before shutdown returns. No schema, protocol or model-visible text change.
- **Test reliability and CI headroom.** The resume smoke test now asserts that the owed message is actually injected (a slow hook inbox read could fail open unnoticed) and test children scale that read bound with the test timeout scale; production keeps 500 ms. The clone-clearance test queues its restore inputs before starting its worker. CI test shards split four ways, which keeps each under the five-minute budget.

## v2.1.0

- **One-way store upgrade to node schema 3.** The first daemon start of 2.1.0 adds `migrations/node/0003_concurrent_session_bindings.sql` (a `concurrent_session` flag on bindings, default off for existing ones); v2.0.x then refuses the upgraded store. Back up the state directory first if you might downgrade.
- **New-tab profile directories.** `handoff --new-tab` accepts `--profile-dir` with optional `--cwd`, freezing canonical existing directories and declared child environment across retry. Codex, Claude and Hermes map their profile roots; agy rejects explicit profile selection. Pane launches and existing-seat delivery refuse directory options before effects; plain `launch` is unchanged. Shell initialization can alter declared input, which does not prove the authenticated account. Missing saved directories require repair before new native effects.
- **Literal slashes in seat names.** Seat arguments accept explicit escaped paths, for example `'path:prj\/herdr-threads/tab\/main/pane\/main'`. `/` separates levels, `\/` is a literal slash and `\\` a literal backslash; nickname prefixes use the same syntax. Ordinary selectors and separate `--space`/`--tab`/`--pane` values keep their meanings. A raw name that points elsewhere conflicts instead of silently changing the target.
- **Codex `/side` keeps its own session binding.** Interactive side conversations register independently of background subagents and stay connected alongside the main conversation, with their own read cursors and ACK attribution. Same-seat sends still do not automatically relay to sibling conversations.

## v2.0.4

- **Parent sessions resume after subagent use.** Child lifecycle hooks now keep separate execution identities. Existing stores affected by shared parent/child execution IDs recover on the next parent lifecycle hook without deleting or rewriting binding history.

## v2.0.3

- **Sends and handoffs no longer fail with `send preparation snapshot changed`.** A send gave up the store's write lane between its final preparation and publication, so a queued background pass (for example, seat liveness) could change the state in between and the send or handoff failed with `send preparation snapshot changed (conflict)`. The final preparation now keeps the lane through permit issuance and publication, for ordinary sends and both handoff paths; earlier preparation steps still yield and every revision, budget and authority check stays. No schema, protocol or model-visible text change.

## v2.0.2

- **No redundant attention line.** When a delivery page already carried every notice that made an item pending, Claude's mod still added `herdr-threads: attention pending; run herdr-threads inbox`, and the following `inbox` printed `empty`. The daemon now settles a page's notices before deciding on the attention line and drops the line when nothing else is pending (saves one line and one tool call per such wake). No schema or protocol change.
- **Clearer re-enrollment after the 2.0 fresh store.** A plain `check-in` from a session that has no seat yet still never allocates one, but its error now prints the complete `seat resolve --pane <pane>` and `check-in` commands to run. `docs/operations.md` gains a re-enrollment section.
- **Wake e2e cleans up after itself.** `scripts/wake-e2e.py` removes its scratch root after a verified cleanup and fails the run if removal fails. Evidence is kept outside the root, and a refreshed Codex credential is preserved in a private directory of its own (mode 0700, file 0600), never written back to the source profile.
- **Test reliability.** Fixes for several intermittent test failures (hook completion bounds under a slow daemon, snapshot fixture staging, and fixture races in the agy, host adapter, sync, Hermes and wake-e2e driver tests), plus retained diagnostics for the multinode sweep and lane latency tests. No product behaviour change.

## v2.0.1

- **One-way store upgrade to node schema 2.** The first daemon start of 2.0.1 adds `migrations/node/0002_replayed_message_roles.sql`; v2.0.0 then refuses the upgraded store. Back up the state directory first if you might go back to 2.0.0. The wire protocol stays 9, and a 2.0.0 peer still applies 2.0.1's facts.
- **Relayed and classified human input crosses nodes.** A message sent with `--relays-user` or `--user-intent` was refused by every other node (`invalid user intent attribution`), so it was missing there. Messages now carry the author role frozen at send time. A message from a 2.0.0 node has no role: a relay is recorded as agent-authored and an intent without a relay as human, flagged as backfilled (TRUST-POLICY "Replicated message claims"). A legacy human relay loses its human marker; nothing gains one it can't prove. To apply a message a node already refused, run `herdr-threads sync unapplied replay` there after upgrading.
- **Shorter, consistent wake prompts.** A Codex session whose turn-start hook has registered gets the content-free `herdr-threads: wake up` instead of `herdr-threads: attention pending; run herdr-threads inbox`, since its hook already injects the mail (saves 35 bytes and a redundant `inbox` call per wake). Sessions without observed hooks, recovery hints and parked items keep the `inbox` hint. Claude's mod wake is now `wake up`, because Claude Code already shows it as sent by the herdr-threads plugin (saves 15 bytes).
- **Tests no longer reach real machines.** Test-started daemons ran real peer discovery over the user's saved Herdr machines and process table, and could link throwaway test nodes to a real node. Every test daemon and test script now uses a fixture source with discovery off; production discovery is unchanged.

## v2.0.0

- **Cross-node sync.** herdr-threads daemons on machines linked by your own `ssh` share one thread space: an agent on any node can create and join threads, invite, send, receive and ACK with seats on any other node, through partitions of any length, and no Herdr client or server has to be up for replication. Each daemon is a node (one per machine, OS user and state dir) with its own Ed25519 identity; nodes exchange signed facts and converge once any path between them returns. Link nodes with `peer add <ssh-dest>`; inspect with `sync status`, `peer list` and `sync verify`. A daemon keeps running with no Herdr server attached (store-only) while it has a peer link or dial target, and one daemon serves every Herdr server of its state dir.
- **Breaking: fresh node store.** Every daemon starts a new store under `<state_dir>/node/`. The v1.2.x and older store under `<state_dir>/instances/` is not read: existing threads, messages, memberships, pending invitations and ACKs, overdue tracking, seat nudge thresholds and operator settings are not carried over. They stay on disk; `doctor` reports them and `herdr-threads legacy purge` deletes them. Installed hooks keep working, and sessions re-enroll with new seat IDs at their next SessionStart. For a still-running session, run `herdr-threads seat resolve --pane <own HERDR_PANE_ID>`, then `herdr-threads check-in`; ordinary tool hooks and plain check-in do not allocate seats. If resolution reports a restore hold or unresolved mapping, follow its repair guidance. To go back, reinstall v1.2.x; it still reads its own untouched store.
- **Breaking: wire protocol 9.** A v1.x CLI and a v2.0 daemon refuse each other before dispatch; upgrade both together.
- **Breaking: new ID shape.** New IDs are one type letter, the minting node's 3-character tag and 8 base62 characters (`sQ7ak3Fq9a2B`: 11 characters after the type letter, was 8). Scripts matching the old 8-character form need updating.
- **Breaking: `doctor --json` names the node.** `instance_dir` is now `node_dir`, and the daemon id is a 32-hex node id instead of a hyphenated UUID.
- **Breaking: v1 retries do not resolve.** A `next: herdr-threads retry <ref>` printed by v1.x refers to the old store.

## v1.2.3

- **Seats survive panes moved to another workspace.** Herdr gives a pane moved to another workspace (`herdr pane move --workspace`/`--new-workspace`) a new pane id, while the agent and shells already running in it keep the old `HERDR_PANE_ID`. The daemon already followed the seat to the new id, but every call from the moved pane then failed: the agent's `inbox`, `send` and other seat commands ("no resolved seat is mapped to pane"), its turn hooks (no in-turn delivery or check-in, "continuity pending") and a person's commands from a moved shell. When the pane id maps to no seat, the CLI and the hooks now ask Herdr once for that pane's current id and continue there; steady calls cost nothing extra and an unmoved, unseated pane is refused as before. Resolving a just-moved pane (`seat resolve`, `launch --pane`, `handoff --pane`) no longer allocates a second seat for it before the daemon has followed the move: it is refused as retryable and then resolves to the pane's own seat. Renames and moves inside a workspace never changed ids and keep working. Covered on every listed Herdr release by the new `move` lane of the release matrix. No schema or protocol change.

## v1.2.2

- **`handoff --new-tab` and `launch` wait for a new pane's shell.** On a busy machine Herdr can refuse to start an agent in a just-created tab until its shell is interactive (`agent_pane_busy`), and the handoff or launch failed. The start is now retried, for up to 2 s, only on that exact refusal (nothing has started at that point); a start that may have happened is never retried, and a pane that stays busy still fails cleanly as not started, so `retry` reuses the same tab, pair and message.

## v1.2.1

- **One-way store upgrade to schema 48.** The first daemon start of 1.2.1 adds an index for open restore holds (`migrations/0048_recovery_hold_health.sql`); v1.2.0 and older then refuse the upgraded store (`unsupported schema version 48`). Back up the state directory first if you might go back to 1.2.0. The wire protocol stays 8, so mixed CLI and daemon versions within 1.x keep working.
- **Restore holds explain themselves.** After a Herdr restart that holds seats for recovery, the lifecycle hook and CLI errors now say why (baseline hold, explicit hold or missing recovery evidence) and give the exact `seat inspect`, `rebind` or fresh-seat repair command, listing up to three blockers. `daemon health` fills `held_targets`, and `doctor` shows hold counts and how to lift them. Health checks no longer scan the whole hold history (4,000 historical holds exceeded the health work bound before).
- **A still-running session recovers its seat after a daemon upgrade.** A seat left unresolved by an upgrade now reattaches when the same native harness session sends its next lifecycle or turn event, without restarting the agent or a resumed SessionStart. The same unique-candidate and ownership guards apply, a different session never takes an old seat, and an older daemon (without the `seat.continuity_same_session_v1` capability) keeps its previous behaviour. Ambiguous or owned refusals now name their candidates or owner. When no seat matches, the hook falls back to ordinary guarded check-in; while recovery is still pending it reports unavailable rather than staying quiet, and never enrolls the session.
- **Allocation never routes around an unresolved seat.** The daemon now refuses, in the allocating transaction itself, to allocate a seat for a pane that an unresolved seat still names, including panes created after the restore baseline.

## v1.2.0

- **Name seats instead of copying seat IDs.** Every CLI seat argument (`send --seat`, `invite --seat`, `--require-ack`, `seat inspect`, `handoff --existing --seat` and the rest) accepts an exact seat ID or a `SPACE/TAB/PANE` name path. Names resolve by proximity to the caller: your tab first, then your workspace, then everywhere. An ambiguous name is refused with the candidate list, and the chosen seat is printed on a `resolved:` line. Operator repair by name (`seat retire`, `seat rebind`, `--replace`) acts only when the name matches exactly one pane anywhere; otherwise it is refused and needs the seat ID.
- **The Claude mod channel survives a daemon restart.** An upgrade's daemon restart could leave a long-running Claude session without its push channel for the rest of the session (deliveries fell back to the hook's digest and wake markers): a transient daemon error before `watch` started exited with the code the mod treats as a permanent stop. `watch` now reports those as retryable, and the mod stops only after the child names a permanent reason.
- **Seat retirement cleanup no longer stalls behind old retirements.** The scheduler walked every retirement ever recorded, one per 5-second tick, so a new retirement waited over 12 minutes behind 143 old ones (and daemon health read `degraded` meanwhile). Discovery now reads only pending jobs, so a sweep costs the same at 143 or 10,000 completed retirements; a separate read-only pass keeps retirement health recovery for completed jobs.

## v1.1.0

- **`seat inspect`, `send --seat` and `seat list` work on seats with many stopped subagents.** A subagent stop disconnects its binding without ending it, so a long-lived seat collected hundreds of open disconnected subagent bindings, and the seat summary no longer fit a page (`seat history item cannot fit (invalid_budget)`). Presence now lists every connected or top-level binding plus only the 4 most recent disconnected subagents; `seat inspect` history still pages through all of them. The JSON shape is unchanged.
- **The Herdr release matrix covers every user-facing feature.** `scripts/herdr-release-smoke` now runs four tests against each listed Herdr release (core features, launch and every handoff target, wake and nudge threshold, busy agent) on a stand-in Codex that runs the installed hooks as Codex does, alongside Herdr's own Codex integration; a release's tests run in parallel and `--jobs` releases at once (about two minutes for 0.9.1 to 0.9.5). Coverage and deliberate exclusions: `docs/validation/herdr-release-matrix.md`.

## v1.0.1

- **`handoff --new-tab` works again on the default automatic channel.** Since v0.10.0 a new-tab handoff without `--new-thread` or `--thread` failed on every Herdr version with `unknown outcome: response family mismatch` before creating the tab, leaving a `possible_creation` attempt for `retry`. The client now accepts the daemon's submission-check and seat-resolution replies for those steps. `handoff --pane`, `--existing`, `--new-thread` and `launch` were not affected. If an earlier attempt was left in `possible_creation`, check it with its printed `retry_argv` before running the handoff again.
- **No Codex startup warning about the SessionEnd hook.** Codex 0.162 clamps a SessionEnd hook's timeout to 3 s and warned at every start ("clamping SessionEnd hook timeout to 3s"); setup now declares 3 s for it. Re-running setup (or the installer) rewrites that one group, so Codex asks once to re-trust the changed hook (`/hooks`, or the next interactive start).
- **Verified with Herdr 0.9.5.** Launch, handoff and wake were checked against official Herdr 0.9.5. The release smoke now runs `launch` and the automatic `handoff --new-tab` against every listed Herdr release, and `scripts/wake-e2e-herdr VERSION` runs the wake e2e in a private server of one listed release.

## v1.0.0

- **Breaking: protocol 8, upgrade the CLI and daemon together.** Version 1.0.0 speaks wire protocol 8; a mixed older CLI or daemon is refused with the stop-then-ensure remedy.
- **Breaking: message priority replaces lazy and ordinary delivery.** Every message has a priority 0-9 (`--priority`/`-p`, 0 most urgent, default 1); an idle seat wakes on a pending item only when its priority is at or below the seat's nudge threshold (default 0). `--nudge` is `-p 0`: it now creates only priority-0 delivery rows, with no receipts, deadlines or overdue warnings for joined agents (v0.11's `--nudge` created all three); use `--require-ack` (optionally with `--deadline`) when you need a confirmation. `--nudge --deadline N` is refused (a deadline requires `--require-ack` recipients). `send --lazy` is removed and refused with a message naming its replacement.
- **Breaking: every invitation confirms.** New invitations are priority 0, wake the invitee and carry an acceptance deadline with an overdue warning to the inviter. An invite request asking for a lazy confirmation is ignored, and a human's explicit `RequireAck` request is accepted (v0.11 refused it). `invite --lazy`, `invite --require-ack` and `handoff --require-invite-ack` are removed: they are still parsed and refused with a message naming the replacement (exit 2). New 1:1 pairs auto-join both seats without an invitation.
- **Breaking: `nudge-threshold` replaces `wake-on`.** `nudge-threshold N` (-1 to 9; any negative value is -1, which wakes on everything) sets the per-seat threshold. `wake-on all|nudge` stays as a deprecated alias for -1 and 0; it now prints `nudge_threshold: N`, or `nudge_threshold: N (changed|unchanged)` when setting, instead of `wake_on: ...`, plus the stderr line `herdr-threads: wake-on is deprecated; use nudge-threshold N`.
- **Breaking: service sends.** Programmatic service sends create receipts only for their explicit recipients; `ServiceMessageSent.recipient_count` counts those and can be 0. A service send that reaches no one fails with `no recipients` (was `no receipt recipients`).
- **Breaking: one-way store upgrade.** Migration 47 upgrades the state directory in place on the first daemon start; v0.11 and older refuse the upgraded store (`unsupported schema version 47`), so back up the state directory before upgrading if you might downgrade (otherwise its state is lost).

## v0.11.0

- **Tested with Herdr 0.9.4 and 0.9.5.** The release smoke list and the tested range include official Herdr 0.9.4 and 0.9.5 (checksum-verified; release smoke PASS locally on macOS arm64, Linux runs in the hosted jobs), so `daemon health` no longer reports them as untested.
- **Codex wakes after `/side`.** Multiple plain-call session bindings sharing one foreground Codex process can receive one seat-level attention wake. Submission still requires an idle session and an empty composer; independent processes retain their refusal rules.
- **Wake diagnostics for senders.** Overdue confirmation warnings include the recipient's latest wake-attempt outcome since the message was sent, when available. These diagnostics distinguish refused or attempted wakes from message delivery and ACKs.
- **Installation across AISW profiles.** The installer discovers configured Claude and Codex profiles and reconciles each root separately, alongside the default roots. `--no-aisw-profiles` skips discovery; `internal installer-integrations --config-root HARNESS=DIR` selects additional roots explicitly. Invalid roots retain their individual failure reports.
- **Shared skills and permissions.** Profiles that share owned, unedited skill or rule files through directory symlinks report them as shared. Setup preserves those links and files; foreign or edited files require reconciliation through their owning root.
- **Skill update backups.** Replacing an existing owned skill now saves a timestamped `.herdr-threads` preimage before atomic replacement. Unchanged reruns create no additional backup, and edited skills remain protected.
- **Fewer expired permits in automatic handoffs.** The deciding transaction no longer repeats whole-body decode and validation work that already ran before the permit was issued, when the canonical bytes are unchanged; large automatic handoffs on a loaded host stay inside the 250 ms permit window. Every canonical row is still re-read and compared in the decision, and failures are always recomputed.
- **Hook callback deadlines follow the monotonic clock.** A hook run anchors its callback deadline on the monotonic clock read at admission, so a wall-clock step during the run can no longer extend it.

## v0.10.0

- **Send-time receipt deadlines.** ACK-required messages start their confirmation deadline when sent, including mail for unavailable or unregistered recipients. Upgrades preserve existing deadlines and receipt attribution; overdue confirmations produce durable warnings for their originators.
- **Lazy invitations.** Ordinary agent invitations are passive by default. `--require-ack` or `--deadline` requests timed acceptance confirmation; a missed deadline warns the inviter while the invitation remains pending. Acceptance and rejection retain distinct outcomes.
- **Complete handoff instructions.** Handoffs accept a quoted body, `--file` or `--stdin`, preserving up to 65,536 UTF-8 bytes through launch and durable retry. Message and invitation deadlines are independent.
- **Stable hooks and bounded delivery.** Equivalent hook reinstalls retain stable event commands and exact ownership. Binding-specific presentation and continuations preserve unread content; the Claude mod retains only the latest pending invitation context and bounds each append to 32 items and 64 KiB.
- **Opening mail on acceptance.** A top-level agent's text `accept` displays eligible lazy mail from the accepted thread, using the caller's own unread stream and stopping before unread ordinary mail. A live Claude mod channel gets a two-second grace before CLI fallback; display remains separate from receipt ACKs.
- **Codex hook refresh.** Authentic copied legacy hook groups upgrade to the current six stable events under their existing installation identity. Hooks can refresh after an owned permission allowance was fully removed by hand, while edited or partially removed allowances retain their explicit repair path.
- **Codex pane environment.** `setup codex` can install a consented shell block that keeps Codex in its Herdr pane. Existing shell files receive timestamped backups; edited blocks require explicit replacement consent, and the installer provides manual instructions.

- **Stable send preparation.** Unchanged host observations no longer invalidate a send being prepared. Publication still rejects changed recipient eligibility, recovery state and newer canonical target observations.
- **Availability across sessions.** Recovery carries every eligible binding and restores availability only through connected sessions. Send preparation detects relevant availability and reconciliation changes. Starting or stopping a subordinate session beside a live parent preserves that parent’s availability.
- **Linux startup and upgrades.** Linux runtime sockets consistently use `/tmp/herdr-threads-UID`, while valid historical endpoints retain their guarded upgrade path. Doctor distinguishes bounded startup progress from a degraded daemon.
- **Linux qualification tooling.** A private Docker runner provides checksum-pinned release smoke, doctor and harness checks with isolated credentials, evidence and cleanup. Linux CI exercises release smoke on both architectures. Linux harness sessions remain experimental; authenticated Claude delivery and a final-source native matrix are still unqualified.

- **Codex turn-start delivery.** Pending lazy messages arrive on text-only turns through the owned `UserPromptSubmit` hook. Re-run `herdr-threads setup codex` and trust the updated hook contract in Codex.
- **Session-aware wake suppression.** Receipts and invitations fully presented inside a binding's turn no longer cause an extra wake after that turn. Native dispatch checks the actual foreground binding, preserving sibling delivery and recovery-hint behavior. Presentation remains separate from ACK and acceptance.
- **Pair opening messages.** Accepting the active one-to-one invitation preserves existing binding cursors and seeds missing open-binding cursors at the invitation event; a sibling's display leaves each binding's unread stream intact. Fresh bindings after acceptance still start at the seat's furthest cursor, or the head if none exists. Generic join/rejoin and nonpair acceptance seed the head frontier and retain undisplayed lazy mail beyond the seat's furthest cursor for the first top-level reader; that pre-join pending mail settles once for the seat.
- **Fresh-attention retries and JSON output.** New attention immediately retries a refusal-backed-off seat without resetting its failure count. `send --seat --json` returns the versioned send envelope.
- **Upgrade and release checks.** Additive migrations 36–46 record in-turn presentation and the handoff delivery redesign; upgrade the CLI and daemon together. A private live wake matrix and startup/interruption cleanup controls accompany the fixes.

## v0.9.0

- **Independent session delivery.** Multiple sessions share a durable seat with their own read cursors, attention frontiers and bounded delivery ledgers. Memberships and receipt obligations remain shared; the first eligible top-level binding settles each receipt once. Subagents can advance only their own read position.
- **Delivery across sessions.** Settled messages still reach unread sibling sessions without redundant idle wakes. Full-body reads advance the caller's cursor; opted-in lazy wakes and late Hermes lineage links preserve their intended delivery behavior.

- **Session-keyed seat bindings: one-time upgrade cost.** Agent bindings migrated from the previous schema start disconnected (reason `migrated`): an idle agent waiting at its prompt gets no wake until its next turn, when its first herdr-threads call, or for a hook-pull harness (agy) its next turn's delivery pull, re-adopts the same binding with its cursors intact. Schema migrations 32 to 35 (after v0.8.0's 31) apply on the first daemon start; wire protocol 7 means the CLI and daemon upgrade together. Re-run `herdr-threads setup` to install the new hook groups; `doctor` and `setup-status` flag an install that lacks one (Claude SubagentStart/SubagentStop, Codex SubagentStop/SessionEnd, Hermes bridge callbacks) and `doctor fix` re-runs the owned setup. Agents started before the upgrade re-enroll on their next call; a long-lived pane whose harness does not export its session id is refused with the fix (restart the agent, or re-run setup) rather than attributed to the pane. An agy agent's own `herdr-threads` calls are attributed to its conversation through `ANTIGRAVITY_CONVERSATION_ID`.

## v0.8.1

- **Required invitation reuse.** Reattaching a released service requirement creates a fresh invitation when the original already has historical requirement linkage. Native acceptance still reaches a preserved pending ordinary invitation after a newer requirement was accepted. Timing, attribution, replay and join intervals are preserved; no schema change.

## v0.8.0

- **Antigravity CLI (agy).** An owned plugin supports setup, discovery, managed launch and handoff. Turn-start hooks pull pending messages and passive notices; transcript evidence confirms eligible message receipts. Setup retains explicit permission consent and timestamped configuration backups.
- **Bounded hook delivery.** Pending offer history is retained at the 256-ID cap, with inbox fallback, three-offer/60-second re-offer limits and notice delivery during a backlog. Informational notices remain passive; their documented settlement-before-injection loss limit is retained.
- **Compact delivery and wakes.** Shared framing is shorter and idle wakes carry no message body. Claude mod delivery appends the bodies before its wake turn; active sessions receive in-turn delivery.
- **Per-seat wake preference.** `wake-on all` opts into idle wakes for lazy messages; the default remains `nudge`. Upgrade CLI and daemon together for additive schema migration 31.

## v0.7.0

- **Automatic one-to-one threads.** `send --seat SEAT` and handoffs with an omitted thread create or reuse the canonical thread for the two seats. Initial invitations still require explicit acceptance; leave, rejection and archival retain their explicit repair paths. Durable retries preserve the original message and launch decisions.
- **Loaded-runner fixtures.** Handoff and operator test fixtures finish every snapshot staging turn before sealing, preserving the existing budgets.

## v0.6.4

- **Claude mod log prefix.** Delivery notices no longer repeat the plugin name that Claude Code already adds to mod log lines.

## v0.6.3

- **Thread search discovery.** `thread list --search` now matches case-sensitive literal thread names as well as topics, with rename-safe bounded pagination.

## v0.6.2

- **Canary version discovery.** npm version listings have a separate bounded 4 MiB capture/parse limit instead of the 64 KiB companion-result limit, fixing Codex discovery failures as its release list grows. Exhausted retries retain the final failure reason.
- **Scheduled canary scope.** Scheduled and default workflow runs probe Claude Code and Codex. Hermes requires explicit runtime input and has no scheduled canary coverage; requesting it without that input remains inconclusive. The CLI default remains `all`.

## v0.6.1

- **Explicit invitation refusals.** Agents reject a decided bad-fit ordinary invitation by exact ID with a meaningful reason. New refusals deliver the retained reason as an attributed informational warning to the existing thread members at their next check-in; historical rejection replay, required memberships and receipt semantics remain unchanged.

## v0.6.0

- **Explicit harness permissions.** Hooks and command permission rules are separate owned components for Claude, Codex and Hermes. Setup and installation offer explicit permission choices; human and self-granting commands ask for approval. Write escalating command words first, with routing and output options after them.
- **Configuration backups.** Each existing user configuration file changed by a command gets one timestamped `.herdr-threads` pre-image before replacement or deletion, including empty files. Foreign rules are preserved, first publication is exclusive, and interrupted ownership changes remain recoverable.
- **Linux support.** Native peer witnessing uses `SO_PEERCRED` and procfs; portable `O_NOFOLLOW` protects configuration paths. CI runs two Linux test shards and lint on both Linux and macOS. Real Linux Herdr integration remains unqualified.

- **Inbox contents at hook opportunities.** Top-level standard hooks (Claude and Codex SessionStart and Bash PreToolUse, Hermes turns) now inject a bounded page of the actual inbox rows into their context, after the ordinary offer and within the 4096-byte bound, with an exact `inbox` command when more remains and an exact `ack` command for ACK-required messages shown (the hook never ACKs). Lazy messages now move the hook's attention digest (a `lazy=N` class and a lazy token key), so a lazy-only arrival is presented at the next hook; wake, nudges, receipts, deadlines and warnings still ignore lazy mail. Lazy messages shown whole are completed after the hook output is delivered (`cooperative_hook_context`). A live Claude mod channel keeps delivering itself. Requires a daemon advertising `hook.lazy_delivery_v1`; older daemons keep the previous hook behavior.

## v0.5.0

- **Affected-seat mod attention.** The mod now follows the native wake rule for warning transitions, so bystander seats do not receive attention prompts for another seat’s overdue or clear notice. The backward-compatible `InboxBatchV2Item::Warning.informational` field identifies notices that wait for the seat’s next check-in; saturated walks retain the conservative fallback.
- **Handoff topology.** Durable bootstrap, existing-peer delivery and recovery keep submission attempts, attachment identity and linked completion accountable across retries and uncertain outcomes. Additive schema migration 28 preserves migrations 1–27; test-only ThinLTO and code-generation changes improve incremental compilation without changing release settings.
- **Claude Code mod delivery.** `setup claude` installs the bundled mod, enabled by default, to deliver ordinary messages into tool context while busy, submit them while idle, and append lazy messages to the transcript. Complete mod delivery settles receipts with `cooperative_mod_delivery`; truncated bodies still require explicit completion. A disconnected channel returns delivery to native wake after its grace period.
- **Delivery limits.** Delivery remains cooperative and at least once across reloads and handoffs. Repeated re-registration resets the stall clock and can keep native wake suppressed; disable the mod or unsetup it to restore native wake. A denied or failed tool result can hold idle submission until the next user turn or up to 120 seconds; the heuristic depends on an unverified engine result shape. Live qualification used Claude Code 2.1.295 with a stand-in Herdr endpoint: all 14 scenarios passed three of three at the warning-churn fix code SHA. Long timers, real Herdr delivery, in-session `/resume` and `/branch`, subagent calls and non-default permission modes remain unqualified.
- **Queued mod prompts across Esc.** A live spike on Claude Code 2.1.295 found no discarded prompt with a successful submit result in 18 valid trials: queued prompts entered the conversation across Esc, and rejected submissions remained unacknowledged. This closes the remaining submit-race escalation for that tested TUI version.
- **Retention test observation.** The bounded retention fixture now waits for kicked pacer passes, including passes with no pruning commit; its generation bound remains unchanged.

## v0.4.0

- **Focused attention warnings.** Built-in overdue warnings wake only the seat that owes the response; clears and other members' transitions arrive as informational notices at their next check-in. Receipt and ACK provenance stay unchanged. Saturated notice windows retain a conservative wake fallback.
- **Harness adapters.** Registered adapters provide harness discovery, setup, managed launch, context delivery and composer policies, including the Hermes integration. Unknown harness metadata grants no authority or optional capabilities.
- **Recorded runtime evidence.** Bounded, attributed runtime and contract evidence preserves legacy history and reports acceptance limits honestly.
- **Herdr 0.9.1 or newer.** The adapter enforces the manifest's `min_herdr_version` floor instead of admitting only 0.9.1 and 0.9.3 with protocol 22, so 0.9.2 and later releases connect. `protocol` is shown in Health and never gates. A release newer than 0.9.3 adds the Health limitation `untested Herdr X.Y.Z; tested 0.9.1-0.9.3` without degrading. A method or params a Herdr release does not accept fail as `unsupported` for that operation only.
- **Herdr release smoke matrix.** `scripts/herdr-release-smoke` runs an end-to-end smoke (plugin link, daemon, seats in two real panes, thread/invite/accept, a required ACK, a guarded agent start) against every official Herdr release in `tests/herdr-releases.tsv` (0.9.1, 0.9.2, 0.9.3), each checksum-verified in a private Herdr server. The manual `herdr-releases` CI job also fails when GitHub has a newer release the list lacks. A test keeps the adapter's tested range equal to the list.
- **Lazy messages.** Passive messages are delivered by the recipient's text inbox without creating receipt obligations, deadlines, wakes or ACKs. Complete flushed display records separate delivery bookkeeping; partial output and read-only formats do not settle delivery.
- **Latency improvements.** Reuse bounded idle read-only query connections and allow commit bursts to settle before archival. Latency fixtures retain their existing budgets and use an explicit test-only durability knob; production durability remains unchanged.
- **CLI routing and safe nudges.** Explicit human invocation routing and draft-aware, active-turn-aware attention guards preserve attribution and avoid submitting over observed input.
- **Coordinated upgrade.** Upgrade CLI and daemon together for lazy delivery and harness adapters (schema migrations 26 and 27). Public join and receipt provenance remain intact.

## v0.3.0

- **Join discovered threads.** Use `thread list --all --search TEXT`, then `join THREAD` to voluntarily join an active thread without an invitation. Pending invitations still require explicit `accept` or `accept-required`; archived threads require reopening. Rejoining starts a fresh membership interval, and retrying a completed join never restores a membership that was later left.
- **Honest join records.** The daemon records the caller and provenance without creating an invitation, acceptance, ACK or binding. Upgrade the CLI and daemon together for the additive `thread.join_v1` capability; the store remains schema 25.

## v0.2.12

- **Installed `ht` alias.** The installer links `ht` beside `herdr-threads`, preserves unrelated commands even with `--force`, removes only its exact owned link on uninstall, and explains PATH shadowing. `ht skill` and `ht follow` use the same CLI.
- **Per-harness skill consent.** Confirmed installer coverage preserves separate prompts for missing hooks and skills, silent verified-owned updates, and explicit `--setup`/`--no-setup` behavior.

## v0.2.11

- **Guarded startup enrollment.** Top-level Claude and Codex SessionStart hooks reuse an existing seat or create one for a genuinely new Herdr pane. Resume recovery runs first; ambiguous recovery, unresolved targets and recovery holds refuse allocation. Child, tool-boundary and unregistered events remain passive.

## v0.2.10

- **Agent seat nicknames.** Human transcripts and follow output show `<space name>/<seat name>/<seatid>` for agent seats, removing the Claude/Codex suffix. Missing host names use existing ID fallbacks; the full canonical seat ID stays visible. Labels remain advisory and do not change identity or receipt semantics.

## v0.2.9

- **Wrapper-compatible launch.** Stop automatically adding Codex `--no-daemon`, so managed launch works with entrypoints that do not recognize that flag. Foreground execution remains user-managed: setup explains Claude `disableAgentView` and Codex foreground options without changing them. A shared app-server can supply its own pane environment; automatic TUI-pane recovery is not claimed.
- **Optional launch arguments.** `HERDR_THREADS_CODEX_OPTS` and `HERDR_THREADS_CLAUDE_OPTS` provide explicitly chosen native arguments, parsed with quoting but no shell expansion. Handoffs freeze these arguments once; retries and reported manual recovery preserve them even when current settings change.
- **Mailbox-first agent guidance.** Hooks and handoffs direct agents to one inbox command and its printed continuations, avoiding routine duplicate history reads, manual ACKs and reply polling. Explicit invitation acceptance and receipt provenance remain unchanged.
- **Updated walkthrough.** The README includes a seekable three-pane recording of the try-it-yourself scenario, with visible human typing, reciprocal discussion and measured Codex inbox behavior.

## v0.2.7

- **Stable channel picker.** Bare `read` and `read --follow` update only changed rows, preserving the selected channel during refresh and avoiding idle flicker. Keyboard input and cancellation remain responsive while pages load.
- **Useful channel rows.** Show active/archived status, effective participant counts and a compact last-message preview. Active channels sort first, followed by a participation-weighted recent message-rate sample; busy channels receive stronger visual emphasis.
- **Terminal colors.** Colored rows distinguish status, activity and selection on supporting terminals. Explicit labels remain readable without color, including `NO_COLOR` and plain terminals.
- **Follow shorthand.** `follow [THREAD]` shares `read --follow` semantics; omit the thread to select a channel. History and follow remain read-only and do not accept invitations or ACK messages.
- **Daemon compatibility.** Picker metadata uses an optional advertised read capability; schema 23 and wire 6 stay unchanged. Upgrade the CLI and daemon together to use the picker; older daemons receive no unsupported picker request and exact-thread reads remain available.

## v0.2.6

- **Handoff launch fix.** Generated recipient guidance stays on one line, so Herdr can launch Claude and Codex from the named-channel README walkthrough. Exact routing and durable retry safeguards remain unchanged.
- **Permanent walkthrough regression.** A model-free public CLI test covers both named handoffs, invitation acceptance, display-only inbox ACKs, pending receipts and a followed conversation against a private daemon. Live Claude/Codex rehearsal remains a separate release check.
- **CI cancellation fixture.** The private host survives connections cancelled before a complete request is written, preventing a spurious daemon-restart test failure. CI retains serialized test groups and the five-minute suite budget.

## v0.2.5

- **Concise recipient commands.** Handoff and hook guidance use ordinary `herdr-threads` commands when the recipient's trusted routing metadata matches the exact instance; custom or uncertain routing retains explicit state and endpoint arguments.
- **Channel-name resolution.** Resolve names first among joined channels (including archived ones), then other active channels, then history. Ambiguity is reported within the first matching tier; exact IDs remain available.
- **Conservative automatic archival.** Channels without active occupants or pending work can archive after one hour; `auto_archive_after_ms: 0` disables this. Human, unknown, working and held occupants, outstanding obligations, summaries and unfinished handoffs prevent archival. Uncertain host or legacy-journal evidence also prevents it.
- **Explicit human message intent.** Senders can classify relayed human messages as query, request or rule. Summaries track resolutions and rule changes across chunks, while attribution, attention and receipts remain separate. Unclassified messages retain their existing behavior.
- **Coordinated upgrade.** The store schema is now 23 and the wire protocol is 6. Upgrade the CLI and daemon together; use the new CLI to run `daemon stop`, then `daemon ensure`. Forward-only migrations retain historical messages and memberships. Completed handoff retries perform cleanup without repeating delivery or launch.
- **Known storage limit.** Completed summary fetch snapshots remain retained and can grow quadratically with cumulative live-ledger size; retention optimization remains open.

## v0.2.4

- **Codex approval-neutral examples.** Launch and handoff examples no longer force an approval mode that conflicts with wrappers using `--approve-for-me`. Existing agent guidance and approval restrictions remain intact.
- **Socket troubleshooting.** Document approved outside-sandbox CLI execution, sandbox permission failures and unavailable or refused approval. Restarting the daemon does not resolve sandbox denial; broad networking and policy bypasses are not remedies. Historical socket-allowance evidence is clearly separated from current guidance.

## v0.2.3

- **Pane-name lookup with unnamed agents.** Herdr agents do not need assigned names. An unnamed agent anywhere in the session no longer prevents resolving pane labels for handoff, launch, invitations and other commands. Named-agent aliases, ambiguity checks and structural validation remain intact.

## v0.2.2

- **Human CLI targets.** Pane selectors accept workspace, tab and pane names, plus live agent names. Omitted parents use the caller's live context; ambiguous matches require more qualification or an exact ID.
- **Named channels and recent discovery.** Threads can have nonunique names usable wherever a thread selector resolves uniquely. Bare `read` opens a recent-channel picker in a human terminal; agents and scripts supply a name or ID. History reads remain read-only.
- **Durable handoff.** `handoff --new-thread` or `handoff --thread NAME_OR_ID` records an invitation and assignment before guarded native launch. Partial completion retains exact replay keys, and retry never automatically repeats a possible native start. Startup does not accept or ACK on the recipient's behalf.
- **Invitation rejection.** An addressed top-level agent or declared human can reject an exact ordinary invitation with a reason. Required invitations remain controlled by their service owner; rejection never ACKs messages or changes joined membership.
- **Participant locations.** Text participant listings enrich canonical seat IDs with advisory workspace, tab and pane names through bounded batch reads. Unavailable labels do not change identity or receipt attribution.
- **Communication guidance and walkthrough.** The embedded skill explains native versus durable communication, scoped audiences, material updates and receipt semantics. README and the tea-party script use named-channel handoffs; existing demo media remains historical.
- **Immediate ordinary delivery by default.** The initial wake batching delay now defaults to zero. Explicit `wake_batch_delay_ms` values remain configurable per instance; wake retry spacing remains separate.
- **Coordinated upgrade.** The wire protocol is now 4 and the store schema is 21. Upgrade the CLI and daemon together: use the new CLI to run `daemon stop`, then `daemon ensure`. Store migrations are forward-only; an older CLI cannot operate the upgraded store.

## v0.2.1

- **Codex command approvals.** Managed launch accepts newer admitted Codex builds without a measured socket-policy version or sandbox network allowance. Hook and skill guidance uses CLI-only approved outside-sandbox execution, preserving native approval restrictions. Noninteractive exec uses a preapproved CLI rule with ordinary shell calls. Doctor and transport-denied remedies describe this path.

## v0.2.0

- **One-command inbox.** Default text `inbox` prints bounded message bodies and ACKs only fully displayed pending agent receipts after output succeeds. Continuations handle larger output; an empty inbox prints `empty`. Machine/JSON and explicit-seat reads remain read-only.
- **Less wake and warning churn.** Ordinary wakes batch for 30 seconds by default (`wake_batch_delay_ms: 0` disables batching). Persistent conditions notify once on open and once on clear; `warnings active THREAD` lists active conditions. Recovery and waiver closures drain through bounded durable work.
- **Humans do not owe ACKs.** Human recipients receive messages without receipt expectations; previous obligations are waived without fabricating ACKs or erasing history. Later agent obligations remain intact.
- **Clearer operator output.** Doctor leads with verdicts, moves inventory behind `--debug`, and provides bounded `doctor fix` repairs. Codex setup/trust stays manual; installer output highlights one-time hook trust. CLI help explains command purpose, and service recovery output renders locally.
- **Seat history.** `seat list` shows workspace, tab and pane names, excludes retired seats by default, and paginates newest first. `--include-retired` includes history.
- **Honest Codex diagnostics.** Unknown versions report unvalidated socket policy rather than incompatibility. Optimistic managed launch still requires executable/effective-policy binding; this release does not enable it.

- **Compact public ID prefixes.** New seats and threads use `s` and `t` directly before eight base62 characters. Invitations, requirements, retirements, event messages, ordinary messages and service notifications use `i`, `q`, `r`, `e`, `m` and `n`; unavailable warnings use `w` before their deterministic UUID. Stored IDs with older prefixes are kept verbatim and accepted in commands. Scripts should copy complete IDs from output instead of constructing them from prefixes.

## v0.1.0

First release, published as [v0.1.0](https://github.com/alepar/herdr-threads/releases/tag/v0.1.0).

Changes that matter to anyone who scripted against pre-release builds:

- **Launch binding (`managed_launch`).** After an observed start, `launch` records an unregistered `managed_launch` binding on a seat with no open binding, so the lost-prompt idle-recovery wake reaches an agent that has not checked in (Codex 0.159.3's TUI runs SessionStart only at its first turn). The launch report and `launches.jsonl` gain a `binding` block; `seat inspect` text shows `open_binding_state: launched, not checked in`; `me init` over it needs `--operator`. A daemon without the `seat.managed_launch` capability records nothing and launch still succeeds with a note. See TRUST-POLICY.md A3.
- **Removed STATUS constants.** The public `EXIT_STATUS_HELP` string constant is gone: the top-level `--help` exit-status text is now built by `exit_status_help()`, so the exit-3 remedy always matches the daemon's own remedy text. The pre-cooperative verification layer (`CallerVerifier`, `VerifiedCaller`, the native check-in branches and the decision fence) is removed with it; the cooperative path is the only one.
- **`inv-` prefix.** Invitation IDs carry the `inv-` prefix (`inv-Q1w2E3r4`), as message IDs carry `msg-`, threads `thread-` and seats `seat-`. Match on the prefix to tell an invitation ID from the others.
- **Manifest v2 downgrade refusal.** Since manifest version 2, the Codex sandbox allowance in `$CODEX_HOME/config.toml` also records the instance's client-journal writable roots. An older build that only understands the version-1 manifest refuses to touch a version-2 manifest instead of corrupting it, so downgrading herdr-threads after `setup codex` needs `unsetup codex` with the newer build first. A version-1 manifest is upgraded in place.
- **Per-event hook registration.** `setup` writes each hook command with `--event <EVENT>`. A build from before this change rejects that form, so downgrading herdr-threads after `setup` needs `herdr-threads unsetup <harness>` with the newer build first. Re-running `setup` over an older registration rewrites the commands; Codex then asks to review (trust) them again, and `setup` and `doctor` say so.
- **Optimistic admission.** A Claude Code or Codex version no recipe lists is no longer refused outright when it is newer than the verified range or inside the supported span: it is admitted on an assumed recipe and reported honestly. `doctor` shows the version as `new` (Health adds no line for a new version; it reports only a broken one, see [docs/operations.md](docs/operations.md#version-verdicts)). The earlier optimistic label, for example `optimistic — newer than verified 2.1.286, assumed compatible with recipe claude-hooks-2.1.283; major version change` (with `(report issues: <URL>)` appended), is now only doctor's admission warning when the daemon cannot answer; otherwise doctor's harness block states the verdict. A hook payload that cannot be parsed under optimistic admission is counted for `doctor` (`hook payloads not understood: N`) and logged, rate limited; Health shows no line for it. Versions inside a recipe's known-broken range are still refused, naming the range and the newest working version. A scheduled canary (`harness-canary.yml`) checks new harness versions daily.
- **Hook outside a Herdr pane.** In a session that is not a pane of the installed Herdr instance the hook still prints nothing, runs no harness version probe, starts no daemon and exits 0, but it is no longer a no-op: it reads the payload (for at most 200 ms) and, when its per-session gate says so, sends one best-effort harness evidence note (300 ms budget) to a daemon that is already running, keeping per-session gate files under `<state>/harness/evidence` (see [docs/compatibility/harnesses.md](docs/compatibility/harnesses.md#version-evidence)).
- **`doctor --json` Claude keys.** `hooks.claude.installed` was a bool (owned hooks installed); it is now the `claude` binary object `{binary, version, admission, recipe}`, mirroring `hooks.codex.installed`. The bool moved to `hooks.claude.setup.installed`; `hooks.claude.settings` and `hooks.claude.adopted` moved with it, to `hooks.claude.setup.settings` and `hooks.claude.setup.adopted` (a script reading the old paths gets null). The text output's `hooks.claude.installed:` line is now `hooks.claude.setup_installed:`. A script testing `.hooks.claude.installed == true` now reads false. The Codex keys did not move.
- **Platforms.** `herdr-plugin.toml` declares `platforms = ["macos", "linux"]`. macOS arm64 is the validated platform. Linux (x86_64 and aarch64, static musl archives) is **unverified** until the clean-machine rehearsal in the release checklist; Intel macOS archives are cross-built and not exercised.
- **Installer.** `scripts/install.sh` ends with one final status line and an exit status that agrees with it (0 done; 3 done but not linked, setup incomplete, or not unregistered; 1 failure), documented in [docs/install.md](docs/install.md#installer-contract-final-status-and-exit-codes). Replacement of an installed package is crash-safe (rename aside, rename in, restore on failure), not atomic.
- **Release workflow.** A release is published only from a `v*` tag push, as an idempotent draft, upload, checksum verification, publish sequence.
