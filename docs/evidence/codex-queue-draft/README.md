# Codex composer screens for queue admission (ht-162h)

Captured 2026-11-28 with `herdr pane read <pane> --source detection` from an owned Herdr pane
running `codex-cli 0.172.0` (scratch CODEX_HOME, no herdr-threads hooks). The shell prompt rows
above the Codex header were cut and the working directory was shortened to `~/work`; nothing else
was changed. The version is an observation, not a gate.

| File | Screen |
|---|---|
| `codex-0.172.0-empty` | empty composer (placeholder) |
| `codex-0.172.0-draft` | one-line typed draft |
| `codex-0.172.0-draft-multiline` | two-line typed draft |
| `codex-0.172.0-slash` | `/re` typed, slash-command popup open above the composer |
| `codex-0.172.0-model-picker` | `/model` picker open |

What they show: a draft (one or more lines, and a slash popup) sits in the composer, followed by one
blank row and the status footer `  <model> <effort> · <cwd>`. The picker draws its selected row with
the same `› ` glyph (`› 1. GPT-...`), so the generic composer read takes it for typed text; it ends
in a key-hint footer (`enter select · esc back`) and has no model · path row.
`ComposerPolicy::queue_keeps_draft` for Codex (`src/harness/codex/composer.rs`) admits only the
first shape.

The queue transport's effect on a draft is the 2026-11-14 spike's `draft_is_preserved` case
(`docs/superpowers/runs/2026-11-14-codex-queue-wake/evidence/run-3/results.json`, Codex 0.167.0):
the queued turn's prompt was exactly `herdr-threads: wake up`, and the typed draft stayed in the
composer and was submitted intact later as its own prompt.
