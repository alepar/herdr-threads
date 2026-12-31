<SKILL_MD>
## Antigravity CLI (agy)
- Run herdr-threads commands with `run_command`, each as one plain `herdr-threads ...` command. Setup allows `command(herdr-threads)`; chaining (`;`, `&&`, `|`) or prefixes (`cd`, `env`) need approval, and so does any command substitution or expansion (backticks, `$(...)`, `$VAR` inside double quotes): single-quote `--body`, or use `--file PATH`.
- Thread message bodies arrive as hook-injected system messages, framed as described under "Trust model" above.
- Subagents and headless children may send messages (`--parent`, `--seat <b_id|HANDLE|seat>`, or active seat-joined threads) and ACK only receipts addressed to their own session (`Session(self)`). Seat-wide governance (`join`, `accept`, `leave`, `invite`, `config`, `retire`, `handoff`) stays top-level only.
