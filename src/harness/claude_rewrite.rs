//! Pure shell-line rewrite for Claude subagent Bash calls (spec §1, Claude row).
//!
//! A Claude subagent's PreToolUse payload carries `agent_id`; the hook uses this module to insert
//! `--agent-id=<id>` right after the command word of every simple command that runs
//! `herdr-threads` or `ht`, so the CLI can attribute the call to the subagent. Supports heredocs
//! (`<<`, `<<-`, quoted/unquoted/escaped delimiters) and shell control keywords (`then`, `do`,
//! `else`, `elif`, `!`, `{`). Unrewritable shapes that reference `herdr-threads`/`ht` (`eval`,
//! `bash -c`, `$(...)`, backticks, quoted or path-qualified command words, or unlexable lines)
//! return [`RewriteOutcome::UnrewritableReference`] so the PreToolUse hook fails closed.
use crate::protocol::ids::AgentId;

/// Result of inspecting and rewriting one Claude subagent Bash command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewriteOutcome {
    /// Every `herdr-threads`/`ht` invocation on the line was rewritten with `--agent-id=<id>`.
    Rewritten(String),
    /// The line contains no `herdr-threads`/`ht` command invocation (or already carries `--agent-id`).
    Unchanged,
    /// The line references `herdr-threads`/`ht` in a shape the rewriter cannot safely attribute
    /// (e.g., `eval`, `bash -c`, `$(...)`, backticks, quoted/path-qualified binary, or unlexable
    /// shell syntax). Callers must fail closed (deny the tool call).
    UnrewritableReference,
}

/// Insert `--agent-id=<id>` right after the command word of every simple command whose command
/// word is `herdr-threads` or `ht` (spec §1 Claude row). `None`: nothing rewritten.
pub fn rewrite_command(line: &str, agent: &AgentId) -> Option<String> {
    match rewrite_or_classify(line, agent) {
        RewriteOutcome::Rewritten(out) => Some(out),
        RewriteOutcome::Unchanged | RewriteOutcome::UnrewritableReference => None,
    }
}

/// Rewrite every direct `herdr-threads`/`ht` invocation, or classify the line as unchanged or
/// carrying an unrewritable reference that must be denied.
pub fn rewrite_or_classify(line: &str, agent: &AgentId) -> RewriteOutcome {
    let Some(commands) = lex(line) else {
        return if contains_cli_token(line) {
            RewriteOutcome::UnrewritableReference
        } else {
            RewriteOutcome::Unchanged
        };
    };
    let mut offsets = Vec::new();
    for words in &commands {
        if has_unrewritable_cli_reference(line, words) {
            return RewriteOutcome::UnrewritableReference;
        }
        let Some(at) = command_word(line, words) else {
            continue;
        };
        if words
            .get(at + 1)
            .is_some_and(|next| line[next.start..next.end].starts_with("--agent-id"))
        {
            continue;
        }
        offsets.push(words[at].end);
    }
    if offsets.is_empty() {
        return RewriteOutcome::Unchanged;
    }
    let insert = format!(" --agent-id={}", quote(agent.as_str()));
    let mut out = String::with_capacity(line.len() + offsets.len() * insert.len());
    let mut last = 0;
    for offset in offsets {
        out.push_str(&line[last..offset]);
        out.push_str(&insert);
        last = offset;
    }
    out.push_str(&line[last..]);
    RewriteOutcome::Rewritten(out)
}

fn quote(id: &str) -> String {
    if id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'@' | b'+' | b'-'))
    {
        id.to_owned()
    } else {
        format!("'{}'", id.replace('\'', "'\\''"))
    }
}

/// One shell word as a byte range of the line.
#[derive(Clone, Copy)]
struct Word {
    start: usize,
    end: usize,
}

/// Split a line into simple commands, each a list of words. Supports heredocs (`<<`, `<<-`,
/// quoted/unquoted/escaped delimiters), skipping heredoc bodies without rewriting them.
/// Returns `None` for unbalanced quotes, unbalanced substitutions, or unclosed heredocs.
fn lex(line: &str) -> Option<Vec<Vec<Word>>> {
    let bytes = line.as_bytes();
    let mut commands = vec![Vec::new()];
    let mut pending_heredocs: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' => i += 1,
            b'\n' => {
                i += 1;
                commands.push(Vec::new());
                for (delim, strip_tabs) in pending_heredocs.drain(..) {
                    i = skip_heredoc_body(bytes, i, &delim, strip_tabs)?;
                }
            }
            b';' | b'|' | b'&' => {
                i += 1;
                if matches!(bytes[i - 1], b'|' | b'&') && bytes.get(i) == Some(&bytes[i - 1]) {
                    i += 1;
                }
                commands.push(Vec::new());
            }
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'<' if bytes.get(i + 1) == Some(&b'<') && bytes.get(i + 2) != Some(&b'<') => {
                i += 2;
                let strip_tabs = if bytes.get(i) == Some(&b'-') {
                    i += 1;
                    true
                } else {
                    false
                };
                while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                    i += 1;
                }
                let (delim, next_i) = read_heredoc_delimiter(bytes, i)?;
                pending_heredocs.push((delim, strip_tabs));
                i = next_i;
            }
            _ => {
                let start = i;
                i = word_end(bytes, i)?;
                commands.last_mut()?.push(Word { start, end: i });
            }
        }
    }
    if !pending_heredocs.is_empty() {
        return None;
    }
    Some(commands)
}

fn read_heredoc_delimiter(bytes: &[u8], mut i: usize) -> Option<(String, usize)> {
    let mut delim = Vec::new();
    let start = i;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'<' | b'>' => break,
            b'\\' => {
                let escaped = *bytes.get(i + 1)?;
                delim.push(escaped);
                i += 2;
            }
            b'\'' => {
                i += 1;
                while *bytes.get(i)? != b'\'' {
                    delim.push(bytes[i]);
                    i += 1;
                }
                i += 1;
            }
            b'"' => {
                i += 1;
                while *bytes.get(i)? != b'"' {
                    if bytes[i] == b'\\' {
                        delim.push(*bytes.get(i + 1)?);
                        i += 2;
                    } else {
                        delim.push(bytes[i]);
                        i += 1;
                    }
                }
                i += 1;
            }
            b => {
                delim.push(b);
                i += 1;
            }
        }
    }
    if i == start || delim.is_empty() {
        return None;
    }
    let text = String::from_utf8(delim).ok()?;
    Some((text, i))
}

fn skip_heredoc_body(bytes: &[u8], mut i: usize, delim: &str, strip_tabs: bool) -> Option<usize> {
    let delim_bytes = delim.as_bytes();
    while i <= bytes.len() {
        let line_start = i;
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        let mut line_end = i;
        if line_end > line_start && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let mut candidate_start = line_start;
        if strip_tabs {
            while candidate_start < line_end && bytes[candidate_start] == b'\t' {
                candidate_start += 1;
            }
        }
        let at_eof = i >= bytes.len();
        if !at_eof {
            i += 1;
        }
        if &bytes[candidate_start..line_end] == delim_bytes {
            return Some(i);
        }
        if at_eof {
            return None;
        }
    }
    None
}

/// The index just past the word starting at `i`.
fn word_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' => break,
            b'<' if bytes.get(i + 1) == Some(&b'<') && bytes.get(i + 2) != Some(&b'<') => break,
            b'\\' => {
                bytes.get(i + 1)?;
                i += 2;
            }
            b'\'' => {
                i += 1;
                while *bytes.get(i)? != b'\'' {
                    i += 1;
                }
                i += 1;
            }
            b'"' => i = double_quoted(bytes, i + 1)?,
            b'`' => i = backticked(bytes, i + 1)?,
            b'$' if bytes.get(i + 1) == Some(&b'(') => i = parenthesized(bytes, i + 2)?,
            _ => i += 1,
        }
    }
    Some(i)
}

/// After the opening `"`: the index past the closing one.
fn double_quoted(bytes: &[u8], mut i: usize) -> Option<usize> {
    loop {
        match *bytes.get(i)? {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            b'`' => i = backticked(bytes, i + 1)?,
            b'$' if bytes.get(i + 1) == Some(&b'(') => i = parenthesized(bytes, i + 2)?,
            _ => i += 1,
        }
    }
}

/// After the opening backtick: the index past the closing one.
fn backticked(bytes: &[u8], mut i: usize) -> Option<usize> {
    loop {
        match *bytes.get(i)? {
            b'`' => return Some(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
}

/// After `$(`: the index past the matching `)`, counting nested parentheses and skipping quotes.
fn parenthesized(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 1usize;
    while depth > 0 {
        match *bytes.get(i)? {
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            b'\\' => i += 2,
            b'\'' => {
                i += 1;
                while *bytes.get(i)? != b'\'' {
                    i += 1;
                }
                i += 1;
            }
            b'"' => i = double_quoted(bytes, i + 1)?,
            b'`' => i = backticked(bytes, i + 1)?,
            _ => i += 1,
        }
    }
    Some(i)
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Unquote a simple shell word for command-name inspection (`'herdr-threads'`, `"ht"`, `\ht`).
fn unquote_word(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => {
                out.push(bytes[i + 1]);
                i += 2;
            }
            b'\'' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\'' {
                    out.push(bytes[i]);
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        out.push(bytes[i + 1]);
                        i += 2;
                    } else {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
                if i < bytes.len() {
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `text` contains a standalone `herdr-threads` or `ht` command token (not part of a
/// larger identifier like `ht-aulh` or `herdr_threads`).
fn contains_cli_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_token_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/');
    for needle in ["herdr-threads", "ht"] {
        let nb = needle.as_bytes();
        let mut pos = 0;
        while let Some(idx) = text[pos..].find(needle) {
            let start = pos + idx;
            let end = start + nb.len();
            let before_ok =
                start == 0 || !is_token_char(bytes[start - 1]) || bytes[start - 1] == b'/';
            let after_ok = end == bytes.len() || !is_token_char(bytes[end]);
            if before_ok && after_ok {
                return true;
            }
            pos = start + 1;
        }
    }
    false
}

/// Whether any word in `words` executes `herdr-threads`/`ht` in a shape `command_word` cannot
/// directly rewrite: subshells/backticks containing a CLI token, `eval`/`bash -c`/`sh -c`/`xargs`
/// carrying a CLI token, or a quoted/escaped/path-qualified command word naming `herdr-threads`/`ht`.
fn has_unrewritable_cli_reference(line: &str, words: &[Word]) -> bool {
    // 1. Check command substitutions `$(...)` and backticks in any word.
    for w in words {
        let raw = &line[w.start..w.end];
        if (raw.contains("$(") || raw.contains('`')) && contains_cli_token(raw) {
            return true;
        }
    }
    // 2. Skip leading control keywords and assignments to inspect the effective command word.
    let Some(idx) = effective_command_index(line, words) else {
        return false;
    };
    let raw = &line[words[idx].start..words[idx].end];
    if matches!(raw, "ht" | "herdr-threads") {
        return false;
    }
    let unquoted = unquote_word(raw);
    let base = unquoted.rsplit('/').next().unwrap_or(unquoted.as_str());
    // Quoted (`'herdr-threads'`, `"ht"`), escaped (`\ht`), or path-qualified (`/usr/bin/ht`).
    if matches!(base, "ht" | "herdr-threads") {
        return true;
    }
    // Shell-indirection runners (`eval`, `xargs`, `sh`/`bash`/`zsh`/`dash` `-c`) carrying a CLI token.
    if matches!(base, "eval" | "xargs")
        && words[idx + 1..]
            .iter()
            .any(|w| contains_cli_token(&line[w.start..w.end]))
    {
        return true;
    }
    if matches!(base, "sh" | "bash" | "zsh" | "dash" | "ksh") {
        let has_dash_c = words[idx + 1..].iter().any(|w| {
            let arg = &line[w.start..w.end];
            arg == "-c" || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c'))
        });
        if has_dash_c
            && words[idx + 1..]
                .iter()
                .any(|w| contains_cli_token(&line[w.start..w.end]))
        {
            return true;
        }
    }
    false
}

/// Index of the effective command word after leading shell control keywords, assignments, and
/// simple wrappers (`env`, `command`, `nice`, `timeout`, `time`, `nohup`).
fn effective_command_index(line: &str, words: &[Word]) -> Option<usize> {
    let raw = |i: usize| words.get(i).map(|w| &line[w.start..w.end]);
    let mut i = 0;
    loop {
        let word = raw(i)?;
        if is_assignment(word)
            || matches!(
                word,
                "if" | "then" | "do" | "else" | "elif" | "!" | "{" | "("
            )
        {
            i += 1;
            continue;
        }
        match word {
            "env" => {
                i += 1;
                while let Some(arg) = raw(i) {
                    match arg {
                        "-i" | "--" => i += 1,
                        "-u" => i += 2,
                        _ if is_assignment(arg) => i += 1,
                        _ => break,
                    }
                }
            }
            "command" => {
                i += 1;
                while let Some(arg) = raw(i) {
                    match arg {
                        "-p" => i += 1,
                        "-v" | "-V" => return None,
                        _ => break,
                    }
                }
            }
            "nice" => {
                i += 1;
                while let Some(arg) = raw(i) {
                    if arg == "-n" {
                        i += 2;
                    } else if arg.starts_with("--adjustment=")
                        || (arg.len() > 1
                            && arg.starts_with('-')
                            && arg[1..].bytes().all(|b| b.is_ascii_digit()))
                    {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            "timeout" => {
                i += 1;
                while let Some(arg) = raw(i) {
                    match arg {
                        "--preserve-status" | "--foreground" => i += 1,
                        "-s" | "-k" | "--signal" | "--kill-after" => i += 2,
                        _ if arg.starts_with("--signal=") || arg.starts_with("--kill-after=") => {
                            i += 1;
                        }
                        _ => break,
                    }
                }
                i += 1; // the DURATION word
            }
            "time" => {
                i += 1;
                if raw(i) == Some("-p") {
                    i += 1;
                }
            }
            "nohup" => i += 1,
            _ => return Some(i),
        }
    }
}

/// The index of the `herdr-threads`/`ht` command word of one simple command, after leading
/// control keywords, assignments and the wrappers `env`, `command`, `nice`, `timeout`, `time`
/// and `nohup`.
fn command_word(line: &str, words: &[Word]) -> Option<usize> {
    let i = effective_command_index(line, words)?;
    let word = &line[words[i].start..words[i].end];
    matches!(word, "ht" | "herdr-threads").then_some(i)
}

#[cfg(test)]
#[path = "../../tests/harness/claude_rewrite.rs"]
mod tests;
