# Releasing herdr-threads

How a release is cut, from the fixes to the installed, announced version. The releasing agent (the release coordinator) follows this file. Evidence for each published release lives in [docs/release.md](docs/release.md) ("Current release status"); background on the workflows, archives and Herdr matrix is in the same file and in [docs/install.md](docs/install.md).

## Rules

- **Version:** breaking change = major, new feature = minor, fixes only = patch. The release takes the highest level among its changes. A change to the node store schema is called out in the changelog (it is a one-way upgrade for older binaries).
- **Push policy:** push only `main` and the explicit release tag. Never `--tags` or `--mirror`, never other branches, never `git stash`. The tagger email is the GitHub no-reply address of the maintainer.
- **Commit trailers:** an accurate `Co-Authored-By` trailer crediting the agent/model that authored the commit (when agent-authored). `Outside-adapter:` is retired (it was R13 accounting for the completed agy adapter epic).
- **Real user config is never written:** `~/.claude`, `~/.codex`, `~/.aisw`, `~/.gemini` (tests use isolated homes).
- **Shared Herdr server:** never restart, stop or kill it. Stopping or ensuring the herdr-threads daemon is fine.
- **No duplicate testing:** reuse the owners' evidence for the exact SHA; the merged candidate gets one full suite. A later commit that changes only tests or fixtures reuses the earlier suite, matrix and wake evidence if the production code is identical (say so in the record).
- **Flaky or over-budget tests do not block a release.** Hand them to a fixer tab and proceed. Only a legitimately failing test blocks.
- **The wake e2e runs before every release** (AGENTS.md, "Pre-release wake e2e"). A failure blocks until fixed or accepted by the user and recorded.
- **Never publish credentials** in evidence, records or announcements.
- **Channels:** release announcements go to the `herdr-threads-dev` thread. `psa-global` is for system-wide notices only.

## 1. Collect the fixes

Each fix is done by a fixer in its own worktree and branch, reporting its commit SHA and test evidence; bug fixes and behavior changes include a bead (`bd`) and a regression test that failed before the fix. Requests to fixers go out with `--nudge` (priority 0). Fixers never push, tag or release.

## 2. Release branch

In a release worktree (a fresh `git worktree add -b release/X.Y.Z .worktrees/NAME main`, seeded with `scripts/seed-worktree-target target .worktrees/NAME`; the previous one can be reused): create `release/X.Y.Z` from `main`, cherry-pick or merge the fixers' commits, then add one "Prepare vX.Y.Z" commit: bump `Cargo.toml` and `herdr-plugin.toml` (line 3), run `cargo update -p herdr-threads --offline`, and add the `CHANGELOG.md` entry (heading `## vX.Y.Z`). On macOS use `sed -i ''`; check the diff, since a failed `sed` leaves the version unbumped.

A lane that adds a node schema delta (`migrations/node/NNNN_*.sql` and its `NODE_DELTAS` entry in `src/store/schema.rs`) takes the next free number when it merges: deltas are numbered by position, and a released delta is never renamed or edited. If `main` shipped a delta with the same number meanwhile, rename the lane's file, renumber its entry after the released one, and fix the tests that name the start point (`tests/store/schema.rs`); never hard-code the number elsewhere.

## 3. Qualify the candidate

Start ordinary push/PR CI on the candidate SHA alongside local qualification; only changes confined to `RELEASE.md`, `AGENTS.md`, `CLAUDE.md`, `docs/release.md` and `docs/superpowers/**` skip heavy CI steps (the changes job runs `tests/release/docs_test.sh` on every push). Other documentation remains heavy because it can be embedded or consumed by checks; no manual `ci.yml` dispatch is required. Run from a Herdr pane in the release worktree:

```sh
scripts/release-qualify --evidence-dir /tmp/release-X.Y.Z
```

Queue wake is off by default. Ordinary qualification tests native wake; the
driver reads no operator settings and never probes the installed daemon. To
require queue proof, pass the flag (Linux and macOS only):

```sh
scripts/release-qualify --queue-proof --evidence-dir /tmp/release-X.Y.Z
```

Under the flag the wake driver sets `programmatic_wake on` on each owned Codex
recipient seat in a Herdr pane with `ht human config seat set --seat` in its owned isolated
instance, before the first send. It never writes node settings, edits operator
config or restarts the operator daemon. Other platforms stay native and reject the flag
before work. Linux Codex always records bounded transport observations: actual
Accepted queue wakes use 15 seconds, native wakes retain 6 seconds, and Unknown fails.
The flag additionally requires Accepted for positive queue cases; an all-native
run cannot claim positive queue qualification. Existing UI/resume gates remain.

The driver checks formatting, harness neutrality, peer wire compatibility (`scripts/check-wire-compat`), both clippy feature variants and default features; prebuilds tests and release-proof fixtures; runs the full suite alone with its five-minute budget and unconditional run-scoped leak check; and builds the candidate. Afterward the upstream inventory check and Herdr matrix run alongside the wake driver's self-test and authenticated wake against the newest listed Herdr. The isolated package lifecycle gate and exact CI Python installer commands plus shell installer harness run afterward, avoiding competition with timing-sensitive tests. Every branch has a short private scratch root, state directory and run ID; logs, matrix/wake evidence and `summary.json` are retained. A failed candidate build blocks live wake and binary installers while independent checks continue. Any failed or blocked step makes the driver fail; inspect every failure and retain its evidence.

`--self-test` replaces only the authenticated wake run. All other commands, including the real full suite, upstream inventory check, matrix, package lifecycle and installers, still run; this mode does not qualify live wake delivery. Scratch roots are removed after leak checks; the environment records retain their paths and run IDs for diagnosis.

When the release changes the peer wire or its encoding (e.g. `src/sync/frame.rs`, `src/sync/facts/`, `scripts/wire-compat-baseline.txt`, or any serializer/type change affecting wire bytes), freeze its peer wire after qualification using an absolute workspace-backed `TMPDIR` (so `scripts/freeze-peer-wire`'s detached checkout stays on disk and resolves reliably): `scratch=$(mktemp -d "$PWD/pw-freeze-XXXXXX") && TMPDIR="$scratch" scripts/freeze-peer-wire X.Y.Z --at <candidate SHA> && rm -rf "$scratch"`, and commit the new `tests/fixtures/peer_wire/X.Y.Z/` directory to the release branch (fixtures are append-only: an existing directory is never rewritten, and the decode test fails if a committed file's hash changes). This commit adds fixtures only, so the qualification evidence is reused. If the release changes a wire struct, also add a frozen shadow sibling `tests/support/legacy_wire_vX.Y.Z.rs` per its header edit rule (never edit an older copy in place); the shadow decoder test must decode every frame the release emits toward a peer that did not advertise a new capability. `scripts/check-wire-compat` passes and its baseline delta (new types only) is reviewed. Releases with no peer wire change skip freezing.

A real failure goes back to the fixer who owns the change (merge the release branch into their branch, fix, report a SHA), is cherry-picked, and the affected checks re-run. Keep the commands and results for the record.

## 4. Merge and CI

`git merge --ff-only release/X.Y.Z` into `main`, `git push origin main`. The push starts ordinary CI; if the identical SHA already has a green ordinary run, reuse it. Watch each job as it finishes and act on a failure at once; do not wait for the whole run (CI can catch OS/environment differences that local qualification misses). Failed job logs: `gh api repos/alepar/herdr-threads/actions/jobs/JOB_ID/logs`, with ANSI codes stripped.

## 5. Tag and publish

When CI is green on the release SHA: annotated tag `vX.Y.Z` (`git -c user.email=… tag -a`), `git push origin vX.Y.Z`. `release.yml` builds the four archives and publishes. Wait for it to succeed.

## 6. Verify the archives

For each of the four archives: `SHA256SUMS` equals the digests GitHub reports, `VERSION` and `TARGET` are right, it holds 14 files (including `scripts/install.sh`, which `herdr-threads update` runs) with modes 755/644, the licenses are present, and a credential scan of the extracted tree is clean. Extract each archive into its own empty directory; never run anything from inside it.

If this release froze new peer-wire fixtures at the candidate SHA, verify after tagging that the tagged codec emits identical payload bytes (ignoring only `MANIFEST.md`'s `at`, `commit`, and `generator` provenance lines), keeping the temporary checkout on disk inside the release worktree rather than `/tmp`: `scratch=$(mktemp -d "$PWD/pw-check-XXXXXX") && TMPDIR="$scratch" scripts/freeze-peer-wire X.Y.Z --at vX.Y.Z --out "$scratch/out" && diff -ru -I '^- \(at\|commit\|generator\): ' "$scratch/out" tests/fixtures/peer_wire/X.Y.Z && rm -rf "$scratch"`.

## 7. Install and verify

1. **Backup:** the installer automatically backs up the store, `node.key` and `node.json` into `~/.local/state/herdr/plugins/herdr-threads-backups/` and prunes older backups ([docs/install.md](docs/install.md#updating), "Pre-upgrade backup"); confirm its `backed up ... (schema N, integrity ok)` line on each host.
2. **Each active host:** run `scripts/install.sh --version vX.Y.Z` (or `curl …/vX.Y.Z/scripts/install.sh | bash -s -- --setup --version vX.Y.Z` on remote hosts). The installer already restarts and verifies stale daemons; confirm the running daemon reports `vX.Y.Z`, its binary hash matches the release archive, and the peer link is active — only run manual `herdr-threads daemon stop; herdr-threads daemon ensure` if verification shows a stale daemon is still running.

## 8. Record and announce

Add a concise release entry to `docs/release.md` under "Current release status": tag, source SHA, headline changes, qualification/CI/archive outcomes (noting what was reused and from which SHA). The repository is public: leave out local setup (host names, installs, local paths, evidence locations, credential profiles). Commit and push `main`. Announce on `herdr-threads-dev` (version, headline changes, any one-way upgrade, what to do). Tell any tab waiting on the release.

## 9. Clean up

For each merged fixer: close its tab by its verified label, `git worktree remove` its worktree, `git branch -d` its branch (a fixer branch whose commits were cherry-picked needs `-D`; ask first), and close its bead with `bd close`. Use a subagent for the cleanup. Keep `main` and the release worktree.
