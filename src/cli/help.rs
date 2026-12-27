//! `--help` epilogues assembled from generic core text plus the per-adapter fragments the
//! registered adapters declare (core-sweep D3). Generic text names no harness; adapter text
//! is appended verbatim in registry order, and the kind and `HERDR_THREADS_*_OPTS` lists
//! are generated. Each topic has a `*_in` form over an explicit registry for extension tests.
use crate::harness::registry::{Registry, builtins};

const SETUP_HEAD: &str = r#"No harness named: every registered harness. `setup` sets up every detected harness
and prints one line per harness: installed, already
installed or skipped (not on PATH);
`unsetup` removes recorded installations (on PATH or not); `setup-status` reports
every registered harness. Hook-trust reminders are printed once at the end. The exit status is that
of the first harness that failed; skipped harnesses are not failures.

Agent permissions: --with-permissions grants them, --without-permissions removes them and
keeps the hooks; otherwise setup asks on a terminal and keeps an existing grant current.
Every changed configuration file is first backed up beside it as
<name>.<UTC timestamp>-<uuid>.herdr-threads.

"#;
const SETUP_SCOPE_HEAD: &str = r#"Scope (user level, like Herdr's own agent hooks):"#;
const SETUP_FOREGROUND_HEAD: &str = r#"Foreground agents (inspection; a change only with the explicit consent noted): setup and
setup-status report user settings and manual advice for every
harness."#;
const SETUP_FOREGROUND_TAIL: &str = r#"Otherwise setup never sets these choices;
configured settings, environment and arguments do not prove foreground execution and overrides
may change them."#;
const SETUP_TAIL: &str = r#"Herdr instance: --state-dir and --host-endpoint, else HERDR_PLUGIN_STATE_DIR and
HERDR_SOCKET_PATH (set inside Herdr), else Herdr's defaults when they exist
($XDG_STATE_HOME or ~/.local/state, then herdr/plugins/herdr-threads; $XDG_CONFIG_HOME or
~/.config, then herdr/herdr.sock), else detected with the herdr CLI (`herdr plugin list`,
`herdr status server`).
Ambiguity is refused. The installed hook command is
`<this executable> --state-dir <state> --host-endpoint <socket> hook-event <harness> <EVENT>`
for each native event (legacy hook commands keep working;
`doctor` suggests re-running setup); in any session that is not a pane of that Herdr
instance it prints nothing, runs no version probe and starts no daemon, and only sends a
short best-effort evidence note to a daemon already running (gate files under
<state>/harness/evidence).
Each harness's ownership manifest lives in <state>/setup/. Native commands use the stable
hook-event HARNESS EVENT entrypoint with canonical routing. Installation UUIDs remain in the
manifest, outside shell commands. Equivalent setup retains exact owned groups in place; unrecorded
identical stable groups are foreign and cause a safe refusal. Setup explicitly migrates recorded
legacy hooks; status only inspects them. Changed native commands may require review again.

A hook file that already holds exactly this command's hook groups under another setup's
owner marker (for example a hook file copied with its trust into a second config root) is
adopted: setup records a manifest for it and leaves the file byte-identical (action
`adopted`), setup-status and doctor report it installed (adopted), and unsetup removes only
those groups from that file.

Setup resolves the selected executable without invoking --version, --help or schema probes.
Admission is contract_declared: the registered hook contract is configured, runtime metadata
is unknown. Installation does not prove hook delivery, native support or receipt.

Exit status:
  0  installed / removed / nothing to remove / status reported
  1  refused: the file changed concurrently, an owned entry was edited or removed by hand,
     the recorded allow rule was removed by hand, an unowned identical hook exists (for
     some harnesses also in another config layer), a recorded legacy allowance is partial or
     edited, or a file could not be written
  2  invalid arguments, undetectable Herdr instance, or invalid settings file (not a JSON
     object / not valid TOML, symlink, over 1 MiB)
  4  the named harness is missing from PATH or --harness-binary is not an executable file;
     with no harness named an absent harness is skipped"#;

const LAUNCH_HEAD: &str = r#"Target:
  --pane names one existing Herdr pane at its interactive shell prompt; launch never
  splits or picks a pane and never types into an occupied one. Herdr's
  guarded `agent start` refuses a busy pane.
  --new-tab LABEL creates a tab in --space, else the caller's workspace, and launches in
  its root pane; a herdr-core needs --space (an app space).
  --new-terminal creates a herdr-core terminal parented on the calling terminal.
  --new-terminal --space @MACHINE --cwd DIR creates one on another machine (DIR there).
  A herdr-core target runs the launch gate: --harness-binary and --name are refused, the
  preflight below is the argument check alone, and the agent starts idle.

Preflight (nothing is started when any step refuses):
  - the selected executable must resolve; its registered contract is declared without
    invoking --version, --help or schema probes, and runtime metadata remains unknown;
  - the pane's seat is resolved like `seat resolve --pane`; a recovery-held target
    needs `seat rebind ... --operator` or a fresh seat first;
  - the owned user-level hooks must be set up (`herdr-threads setup HARNESS`) in the
    settings or hook file of the @HINTS@ the agent
    will use (an absolute one the pane's shell exports, else launch's own, else HOME;
    the report's config_dir names it);
  - a last fresh read of the pane just before Herdr starts the agent.

Agent name: --name NAME, else the pane's Herdr label, else s<short seat id>
for a new compact ID (seat-<short seat id> for a persisted ID),
fitted to Herdr's [a-z][a-z0-9_-]{0,31}. If another live agent holds it, launch
retries once with -<short seat id> appended.

Arguments after `--` are passed to the agent unchanged and in order. Optional
@OPTS@ are prepended to those arguments;
unset or empty adds nothing. Use shell-style quotes and escapes; variables and
commands are never expanded.
The combined arguments use the same managed-launch guards. The owned configuration
is on disk, so launch adds no hook or daemon-mode arguments by default.
Native options that would replace the owned configuration are refused. No
auto-approve flag is added.

Launch is not receipt: it never checks in, accepts or ACKs. Invitations and messages
sent before launch stay pending; the agent's session-start hook shows them, and
`herdr-threads inbox --seat SEAT` lists them even when the initial prompt is lost.
After an observed start, the seat gets a `managed_launch` placeholder binding next to
any it already holds (report `binding`; `seat inspect` shows it as launched, not checked
in): it lets the daemon wake the idle agent for pending work before its first check-in
(some harnesses run no session-start hook until their first turn), and the launched
harness's first check-in replaces it. It is not recorded when Herdr shows no single
started process, or when the launched agent has already checked in.

A harness that exits right after the start (for example a harness refusing its arguments)
fails launch at once with invalid_request and the pane's last lines.

Harness choices come from the same-binary registry. Run `herdr-threads models --kind HARNESS` (or `--space @MACHINE` for another machine) to inspect selectable model IDs and efforts; fresh launches refuse definitively unsupported effective model or effort selections before creating topology or resolving seats, and report `unverified` on stderr for explicitly selected models/efforts when catalog evidence is unavailable, stale or non-exhaustive."#;
const LAUNCH_TAIL: &str = r#"Exit status: 0 startup observed; 5 start may have happened but was not confirmed:
inspect the pane (`herdr agent get` / `herdr agent read`) before launching again.
--pane PANE@MACHINE launches on another machine: it runs its own launch there."#;

const HANDOFF_TEMPLATE: &str = r#"Omit --new-thread and --thread for the canonical automatic two-seat channel.
Optionally override it with --new-thread or --thread ID_OR_NAME.
Choose one target mode:
  --pane PANE --kind @KINDS@ launches in an existing explicit pane;
  --new-tab LABEL --kind @KINDS@ creates a tab and launches there;
  --existing with exactly one --seat SEAT or --pane PANE delivers durable work
    to an existing canonical seat without launching or restarting its session.
On another machine: --pane PANE@MACHINE, or --new-tab LABEL --space SPACE@MACHINE
  --cwd DIR (DIR on that machine), or --new-terminal --space @MACHINE --cwd DIR;
  --existing --seat SEAT@MACHINE. A launching handoff to another machine requires --summary,
  takes --profile-dir as an absolute path on that machine, and opens the 1:1 pair (no
  --thread, --new-thread, --thread-name, --topic, --goal or --invite-deadline).
Handoff requires an original top-level Agent and the guarded daemon capability.
--new-tab conflicts with --existing, --tab, --pane and --seat. Directory example:
  handoff --new-tab review --kind HARNESS --profile-dir /absolute/profile --cwd /absolute/workdir -- "Review this change"
--cwd and --profile-dir require absolute existing directories, canonicalized once
before publication. Both refuse for --existing and guarded pane launches; use
--new-tab instead. Plain launch is unchanged. Omitted cwd uses the invocation cwd;
omitted profile retains normal selection. Profile mapping/support is adapter-owned
(see docs/agent-usage.md); a directory is distinct from a native named profile.
The selected profile is declared child input, subject to shell initialization,
not proof of the authenticated account. Retry retains canonical directories and
declared environment, not changed caller defaults or symlink targets. A disappeared
directory refuses before new native effects: restore the saved directory and retry
the reported REF. Configuration contents still undergo current-input checks.
--space selects one live workspace by exact ID or unique label;
omission for creation uses the caller's live workspace, never UI focus. New-tab is
intentional creation even if its label already exists; it does not focus the tab.
For --existing, --space and --tab qualify --pane, or narrow a --seat name.
Delivery forbids --kind, --harness-binary, --name and --agent-arg and ignores the
launch-option environment. A retired, missing or foreign seat refuses; an
unresolved or held seat still receives it, queued until resolved or rebound.
An unbound resolved seat may receive staged work; this does not establish a
working or available session. Delivery reports staged work, not a launch result.

Automatic routing ensures the immutable pair, then sends; launch modes then launch.
Creation joins both seats (no invitation, no accept), reserving two seats; a
pre-upgrade pair's pending invitation still needs accept. No third seat can enroll.
New-tab resolves its seat before Ensure.
Archive requires reopen THREAD; a caller who left uses join THREAD, an invited
caller uses accept THREAD; a target who left/rejected needs invite THREAD --seat SEAT.
No automatic reopen, join or reinvite occurs. Repair reuses the same pair.
Explicit new threads join the sender; explicit existing threads require a joined sender.
--thread-name, --topic and --goal require --new-thread. Automatic topic and goal
are 1:1 SEAT_A SEAT_B with sorted IDs. Explicit new topic defaults to Handoff to DISPLAY:
legacy launch uses the pane display, new-tab uses its label, delivery uses the
canonical seat ID. Goal defaults to topic. --name names the native agent, not the channel.
One positional body after --, --file PATH or --stdin supplies durable work (1..65536 UTF-8 bytes), acquired once and frozen exactly, never native argv.
The body always requires an addressed ACK. --deadline SECONDS sets its independent duration; omitted defaults resolve once at canonical send. Invitations require acceptance; --invite-deadline SECONDS sets its independent deadline. Registration/launch is never acceptance or ACK. The message timer starts at send even without registration or join. Missed requested deadlines notify the original sender.
Native launch options use repeatable --agent-arg=OPTION; launch -- native arguments
is unchanged. @OPTS@ prepend optional
arguments using shell-style quotes and escapes without variable or command
expansion. Unset or empty adds nothing. Launch handoff freezes the combined options
before preflight; retry uses saved arguments even if the environment changes.
Run `herdr-threads models --kind HARNESS` (with `--profile-dir` where supported, or `--space @MACHINE` for another machine) to list exact selectable model IDs and efforts; launching handoffs refuse definitively unsupported effective model or effort selections before creating topology, seats or messages, and report `unverified` on stderr for explicitly selected models/efforts when catalog evidence is unavailable, stale or non-exhaustive.
Explicit ordinary channels stage an invitation when needed; automatic channels
auto-join both seats of a new pair (no invitation). Handoff stages a message addressed to the exact
recipient; launch modes then perform guarded launch. Startup gets fixed inbox
instructions, not a second copy of the body. Handoff never accepts or ACKs for
the recipient, nor declares task adoption or task completion.
Native execution respects the selected harness's approval and structural safety; missing/stale/wrong-profile hook readiness is diagnostic.

Committed work survives failure. pending-ops lists the compound reference; retry REF
resumes exact keyed steps without duplicate messages or invitations. A confirmed
pre-start refusal can retry after repair. Unknown creation cannot automatically
create another tab: inspect the reported exact namespace and attempt. It is distinct
from downstream possible start; possible start, unknown launch outcome or a crash
across launch submission never automatically launches again. Inspect the exact
downstream pane/seat before using any reported manual launch argv after confirming no
agent started. Manual launch guidance does not prove tab noncreation.
Completed retry presents the retained historical report and cleans its own local
intent without repeating effects or proving current availability.

Administrative bootstrap recovery uses human immediately after the executable:
  herdr-threads human [GLOBALS] handoff recover REF --attempt N --created-pane EXACT_PANE
  herdr-threads human [GLOBALS] handoff recover REF --attempt N --not-created
  herdr-threads human [GLOBALS] handoff recover REF --attempt N --cancel --reason TEXT
Keep the exact reported reference, positive attempt N, state directory and endpoint;
routing/output globals follow immediate human. Root --human selects output only.
Recovery needs the guarded daemon capability and records a separate local-account
operator assertion, preserving the original agent identity. Created-pane asserts
this exact result belongs to the inspected attempt and needs fresh coherent
structural evidence and ordinary guards; labels are not ownership evidence.
Not-created asserts inspected noncreation and quiescence. Cancellation asserts
quiescence and administrative abandonment, not completion; reason is nonblank and
at most 4096 UTF-8 bytes. A known in-flight invocation refuses conflicting recovery;
snapshots or guessed process IDs do not prove quiescence. Recovery never launches
downstream work. Bootstrap cancellation refuses while an exact legacy child fence
or live hint remains; that child may stay protected indefinitely after pane loss
or retirement.
Recovery replay presents its exact recorded decision, never authorizes a newer
attempt. Product cleanup never closes created topology."#;

/// Non-empty `fields` of every registered adapter, in registry order.
fn fragments(
    registry: &Registry,
    field: impl Fn(&crate::harness::adapter::AdapterText) -> &'static str,
) -> Vec<&'static str> {
    registry
        .registrations()
        .iter()
        .map(|registration| field(registration.text()))
        .filter(|text| !text.is_empty())
        .collect()
}

/// The config-root variables adapters name (`A / B`), or a neutral phrase when none does.
pub(crate) fn config_root_hints(registry: &Registry) -> String {
    let hints = fragments(registry, |text| text.config_root_hint);
    if hints.is_empty() {
        "config root".to_owned()
    } else {
        hints.join(" / ")
    }
}

/// `A / B` over the native-options variables of the accepted adapters, or a neutral phrase.
fn options_list(registry: &Registry, include: impl Fn(&str) -> bool) -> String {
    let keys = super::launch::registered_options_keys(registry, include);
    if keys.is_empty() {
        "The native-options variables".to_owned()
    } else {
        keys.join(" / ")
    }
}

/// The `--kind` values a bootstrap plan accepts (the V1 targets and every adapter with a
/// launch policy), in registry order.
fn bootstrap_kinds(registry: &Registry) -> Vec<&'static str> {
    registry
        .registrations()
        .iter()
        .map(|registration| registration.metadata().id)
        .filter(|id| crate::harness::launch::bootstrap_target(registry, id).is_some())
        .collect()
}

pub fn setup_help() -> String {
    setup_help_in(builtins())
}

pub fn setup_help_in(registry: &Registry) -> String {
    let mut help = String::from(SETUP_HEAD);
    help.push_str(SETUP_SCOPE_HEAD);
    for scope in fragments(registry, |text| text.setup_scope) {
        help.push('\n');
        help.push_str(scope);
    }
    help.push_str("\n\n");
    help.push_str(SETUP_FOREGROUND_HEAD);
    for foreground in fragments(registry, |text| text.setup_foreground) {
        help.push(' ');
        help.push_str(foreground);
    }
    help.push(' ');
    help.push_str(SETUP_FOREGROUND_TAIL);
    for notes in fragments(registry, |text| text.setup_notes) {
        help.push_str("\n\n");
        help.push_str(notes);
    }
    help.push_str("\n\n");
    help.push_str(SETUP_TAIL);
    help
}

pub fn launch_help() -> String {
    launch_help_in(builtins())
}

pub fn launch_help_in(registry: &Registry) -> String {
    let mut help = LAUNCH_HEAD
        .replace("@HINTS@", &config_root_hints(registry))
        .replace("@OPTS@", &options_list(registry, |_| true));
    for notes in fragments(registry, |text| text.launch_notes) {
        help.push_str("\n\n");
        help.push_str(notes);
    }
    help.push_str("\n\n");
    help.push_str(LAUNCH_TAIL);
    help
}

pub fn handoff_help() -> String {
    handoff_help_in(builtins())
}

const MODELS_HEAD: &str = r#"Read-only model discovery for the selected harness binary and profile directory.
Local queries never contact or start the daemon; `--space @MACHINE` (or `--on MACHINE`)
queries a linked peer daemon over sync (`peer.models.v1`). Never edits configuration
or authentication files, and never embeds a static model allowlist.

Status classes:
  authoritative   exact, current catalog for the selected binary/account scope;
                  fresh launches and launching handoffs refuse unlisted model IDs
                  and unsupported efforts.
  non_exhaustive  helpful catalog that does not enumerate every custom, snapshot or
                  gateway model ID; known disabled entries or invalid efforts refuse,
                  while unlisted IDs proceed unverified.
  stale           cached catalog older than 24h or predating an account change;
                  shown for reference, never used to refuse a launch.
  unavailable     no trustworthy read-only catalog could be read for this binary/scope;
                  fresh launches and launching handoffs proceed unverified.

Scope: --profile-dir selects an explicit profile directory where the adapter's
launch policy supports one (@HINTS@ when omitted, else HOME; resolved on the target
machine when `--space @MACHINE` or `--on MACHINE` is given)."#;

pub fn models_help() -> String {
    models_help_in(builtins())
}

pub fn models_help_in(registry: &Registry) -> String {
    let mut help = MODELS_HEAD.replace("@HINTS@", &config_root_hints(registry));
    for notes in fragments(registry, |text| text.models_notes) {
        help.push_str("\n\n");
        help.push_str(notes);
    }
    help
}

pub fn handoff_help_in(registry: &Registry) -> String {
    let kinds = bootstrap_kinds(registry);
    HANDOFF_TEMPLATE
        .replace("@KINDS@", &kinds.join("|"))
        .replace("@OPTS@", &options_list(registry, |id| kinds.contains(&id)))
}

pub fn me_init_help() -> String {
    me_init_help_for(builtins(), agent_session())
}

/// Whether this process runs in an agent session (TRUST-POLICY A4 *Agent session*): its help
/// then names no override.
pub fn agent_session() -> bool {
    super::agent_session_marker(super::env_keys()).is_some()
}

pub fn me_init_help_in(registry: &Registry) -> String {
    me_init_help_for(registry, false)
}

/// The `me init` help; `agent_session` omits the local account's override.
pub fn me_init_help_for(registry: &Registry, agent_session: bool) -> String {
    let markers: Vec<_> = registry.person_guard_markers().map(|m| m.name).collect();
    let session = if markers.is_empty() {
        "a registered agent harness's session variable set".to_owned()
    } else {
        format!(
            "agent markers ({}) or a registered agent harness's session variable set",
            markers.join(", ")
        )
    };
    let operator = if agent_session {
        ""
    } else {
        " A shell that inherited such a variable from an agent runs them with it unset. Where Herdr reports a registered agent harness in the pane, or over a seat with a connected agent \
binding, `ht human me init --operator` overrides the refusal as the local account (later commands in this \
pane then run as you)."
    };
    format!(
        "Run it in your own shell pane, then use `ht human` for thread create, invite, send, \
read, ack and accept there with no --cooperative-* flags. Your actions are recorded as \
operator_human, never as an agent. Messages remain readable, but a human seat owes no ACK and \
gets no overdue-ACK warning, even when a sender uses --require-ack. Re-run `ht human me init` after a daemon restart to \
mark yourself available again. It and the person commands after it are refused inside an agent \
session ({session}), with no override.{operator} A seat holds either you or agents: `me init` ends the seat's \
disconnected agent bindings, and an agent that checks in there later ends yours. Put --state-dir, --host-endpoint and output flags \
after human. --human changes output only. Recover retained person/operator intents with \
`ht human retry REF`."
    )
}
