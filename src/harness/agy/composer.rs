//! agy composer policy, read from `agent read --source detection` captures
//! (`tests/fixtures/agy/composer/`, recipe in its README).
//!
//! The live screen, bottom up: a footer, a full-width `─` rule, the composer rows (`>`
//! first row, two-space continuation rows), a full-width rule. The footer is agy's
//! default (`? for shortcuts …` when idle, blank-led `… Gemini 3.1 Pro · low` with a
//! draft, `esc to cancel …` while a turn runs) or a user-configured statusline, whose text
//! is the user's; so the reader anchors on the rule-bounded box and takes one to
//! [`MAX_FOOTER_ROWS`] footer rows of any text. While a subagent works, agy adds a status
//! region between two more rules:
//!
//! ```text
//! ───────…      composer top
//! >
//! ───────…      composer bottom
//!   ● Agent(self: Probe Child)  Working · 1s
//! ───────…
//! ? for shortcuts …
//! ```
//!
//! Herdr reports such a pane idle (issue #2354), so any `Agent(<name>)` row in the live
//! region makes the screen `Unreadable`. A running turn shows a spinner row
//! (`⣷  Generating...`, a Braille pattern first) right above the composer's top rule,
//! whatever the footer; it, the `esc to cancel` footer, a permission prompt, the shortcuts
//! overlay (many rows below the box) and any other screen are `Unreadable` too. Rows above
//! the live region do not count.
use crate::harness::{
    adapter::ComposerPolicy,
    composer::{self, ComposerRead},
    recipe::PokeCapabilities,
};

const PROMPT: &str = ">";
/// The shortest run of `─` taken for a rule.
const MIN_RULE: usize = 10;

/// agy's empty-composer mode placeholders, exact text.
const AGY_PLACEHOLDERS: &[&str] = &[
    "Plan mode: research & plan only (shift+tab to cycle)",
    "Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
    "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
    "Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
];

pub(super) struct AgyComposer;

fn is_rule(line: &str) -> bool {
    line.chars().count() >= MIN_RULE && line.chars().all(|c| c == '─')
}

/// `● Agent(<name>)  <action> · <elapsed>`, with or without the bullet.
fn is_agent_row(line: &str) -> bool {
    let line = line.trim();
    let line = line.strip_prefix('●').map_or(line, str::trim_start);
    line.starts_with("Agent(") && line.contains(')')
}

/// A background task or timer status row below the composer, e.g.
/// `  ● [18:21:05] 20m timer running` or `  ● [18:38:30] /path/to/cmd running`.
fn is_background_status_row(line: &str) -> bool {
    let line = line.trim();
    let Some(rest) = line.strip_prefix('●').map(str::trim_start) else {
        return false;
    };
    let bytes = rest.as_bytes();
    bytes.len() >= 11
        && bytes[0] == b'['
        && bytes[3] == b':'
        && bytes[6] == b':'
        && bytes[9] == b']'
        && bytes[10] == b' '
        && [1, 2, 4, 5, 7, 8]
            .into_iter()
            .all(|i| bytes[i].is_ascii_digit())
}

/// A status region below the composer's bottom rule: non-empty, holding only
/// subagent rows (`Agent(...)`) and/or background task/timer rows (`● [HH:MM:SS] ...`).
fn is_status_region(region: &[&str]) -> bool {
    let mut any = false;
    for line in region {
        if line.is_empty() {
            continue;
        }
        any = true;
        if !is_agent_row(line) && !is_background_status_row(line) {
            return false;
        }
    }
    any
}

/// Known right-aligned hints agy draws at the right end of the first composer row:
/// `<N> <word> · /artifact to review` (or `· /artifact`) and `<N> task(s) · /tasks`.
fn is_prompt_hint(segment: &str) -> bool {
    if let Some(prefix) = segment
        .strip_suffix(" · /artifact to review")
        .or_else(|| segment.strip_suffix(" · /artifact"))
    {
        let mut parts = prefix.split_whitespace();
        return parts
            .next()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            && parts
                .next()
                .is_some_and(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphabetic()))
            && parts.next().is_none();
    }
    if let Some(prefix) = segment.strip_suffix(" task(s) · /tasks") {
        return !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Strips a right-aligned agy prompt hint from `after_prompt` (the first composer row
/// past `"> "`). Requires right-alignment (leading spaces, two-space separation from left
/// content, or flush to `rule` on a narrow pane) so user-typed text starting at column 2
/// stays untouched.
fn strip_prompt_hint(after_prompt: &str, rule: usize) -> &str {
    if let Some(rest) = after_prompt.strip_prefix(' ') {
        let candidate = rest.trim_start();
        if is_prompt_hint(candidate) {
            return "";
        }
    }
    if is_prompt_hint(after_prompt) && 2 + after_prompt.chars().count() == rule {
        return "";
    }
    if let Some(idx) = after_prompt.rfind("  ") {
        let candidate = after_prompt[idx..].trim_start();
        if is_prompt_hint(candidate) {
            return after_prompt[..idx].trim_end();
        }
    }
    after_prompt
}

/// The most non-empty rows below the composer's bottom rule: agy's one-line footer or a
/// statusline, at least one of them always shown. The shortcuts overlay fills many more.
const MAX_FOOTER_ROWS: usize = 3;

/// agy's default footer while a turn runs (also under a permission prompt).
fn cancel_footer(line: &str) -> bool {
    line.trim_start().starts_with("esc to cancel")
}

/// A turn's spinner row (`⣷  Generating...`, `⡿  Running command...`): a Braille pattern
/// first, then text.
fn is_spinner_row(line: &str) -> bool {
    let mut chars = line.trim_start().chars();
    chars
        .next()
        .is_some_and(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
        && chars.next().is_some_and(char::is_whitespace)
}

/// The composer box: indices of its top and bottom pane-width rules and of the
/// footer's first row, with one to [`MAX_FOOTER_ROWS`] footer rows below the last rule.
struct Frame {
    top: usize,
    bottom: usize,
    footer: usize,
    rule: usize,
}

fn frame(lines: &[&str]) -> Option<Frame> {
    let last = lines.iter().rposition(|line| is_rule(line))?;
    let rule = lines[last].chars().count();
    let footer = last + 1;
    let footer_rows = lines[footer..].iter().filter(|line| !line.is_empty());
    if !(1..=MAX_FOOTER_ROWS).contains(&footer_rows.count()) {
        return None;
    }
    // Full-width rules only: the transcript's separators are shorter.
    let rules: Vec<usize> = (0..=last)
        .filter(|&index| is_rule(lines[index]) && lines[index].chars().count() == rule)
        .collect();
    let [.., prev, _] = rules[..] else {
        return None;
    };
    // When agy renders a status box below the composer (running timers, background tasks
    // or subagents), it sits between the composer's bottom rule and `last`.
    let (top, bottom) = if rules.len() >= 3 && is_status_region(&lines[prev + 1..last]) {
        (rules[rules.len() - 3], prev)
    } else {
        (prev, last)
    };
    Some(Frame {
        top,
        bottom,
        footer,
        rule,
    })
}

/// A running turn: the `esc to cancel` footer, or a spinner row right above the box.
fn turn_running(lines: &[&str], frame: &Frame) -> bool {
    lines[frame.footer..].iter().any(|line| cancel_footer(line))
        || lines[..frame.top]
            .iter()
            .rfind(|line| !line.is_empty())
            .is_some_and(|line| is_spinner_row(line))
}

impl ComposerPolicy for AgyComposer {
    fn capabilities(&self, _: Option<&str>) -> PokeCapabilities {
        PokeCapabilities::NONE
    }
    fn read(&self, detection: &str, pane_width: Option<u16>) -> ComposerRead {
        let detection = detection.replace('\u{a0}', " ");
        let raw: Vec<&str> = detection.lines().collect();
        let lines: Vec<&str> = raw.iter().map(|line| line.trim_end()).collect();
        let Some(frame) = frame(&lines) else {
            return ComposerRead::Unreadable;
        };
        if turn_running(&lines, &frame)
            || lines[frame.bottom + 1..]
                .iter()
                .any(|line| is_agent_row(line))
        {
            return ComposerRead::Unreadable;
        }
        let Frame {
            top, bottom, rule, ..
        } = frame;
        let body = &lines[top + 1..bottom];
        let Some(first) = body.first() else {
            return ComposerRead::Unreadable;
        };
        let first = if *first == PROMPT {
            String::new()
        } else if let Some(text) = first.strip_prefix("> ") {
            strip_prompt_hint(text, rule).to_owned()
        } else {
            return ComposerRead::Unreadable;
        };
        let mut rows = vec![first];
        for line in &body[1..] {
            match line.strip_prefix("  ") {
                Some(row) => rows.push(row.to_owned()),
                None if line.is_empty() => rows.push(String::new()),
                None => return ComposerRead::Unreadable,
            }
        }
        // Trailing empty rows are padding (a cleared last line), not typed text.
        while rows.len() > 1 && rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        let empty = rows.iter().all(String::is_empty)
            || (rows.len() == 1 && AGY_PLACEHOLDERS.contains(&rows[0].as_str()));
        composer::validate_rows(
            &raw,
            &lines,
            rows,
            top + 1..bottom,
            pane_width.map(usize::from).or(Some(rule)),
            empty,
            PROMPT,
        )
    }
    /// `ctrl+u` deletes back to the start of the line, and at a line start joins the
    /// row to the one above, so repeated presses clear every row (captures
    /// `multiline-after-ctrl-u-*`). Unused while stashing is unsupported.
    fn clear_key(&self) -> &'static str {
        "ctrl+u"
    }
    /// The saved text, retyped verbatim. Unused while stashing is unsupported.
    fn restore_text(&self, saved: &str) -> String {
        saved.into()
    }
    /// A swallowed Enter leaves the one-line wake in the composer, where it blocks every later
    /// wake (the composer reads `Text`); one `ctrl+u` clears a single row.
    fn clears_unsubmitted_wake(&self) -> bool {
        true
    }
    fn recognizes_blocked_screens(&self) -> bool {
        true
    }
    /// A permission prompt: the `↑/↓ Navigate` hint and a `> N.` option row among the last
    /// non-empty rows (`tests/fixtures/screen_blocked/agy/`). Otherwise a readable idle
    /// composer is not blocked; a busy turn or an overlay cannot be told.
    fn screen_blocked(&self, screen: &str) -> Option<bool> {
        let screen = screen.replace('\u{a0}', " ");
        let tail: Vec<&str> = screen
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .rev()
            .take(DIALOG_TAIL_ROWS)
            .collect();
        let hint = tail.iter().any(|line| line.starts_with("↑/↓ Navigate"));
        let option = tail.iter().any(|line| {
            line.strip_prefix("> ").is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_digit()) && rest.contains(". ")
            })
        });
        if hint && option {
            return Some(true);
        }
        (self.read(&screen, None) != ComposerRead::Unreadable).then_some(false)
    }
    /// A generating turn shows a spinner row above the composer and, with agy's default
    /// footer, `esc to cancel` as the last non-empty row (`tests/fixtures/screen_turn_running/agy/`,
    /// `statusline-busy`). A readable composer without either is idle; anything else cannot be told.
    fn screen_turn_running(&self, screen: &str) -> Option<bool> {
        let screen = screen.replace('\u{a0}', " ");
        let footer = screen
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())?;
        // A permission prompt carries the same footer: it is blocked, not generating.
        if self.screen_blocked(&screen) == Some(true) {
            return None;
        }
        if cancel_footer(footer) {
            return Some(true);
        }
        let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
        if frame(&lines).is_some_and(|frame| turn_running(&lines, &frame)) {
            return Some(true);
        }
        (self.read(&screen, None) != ComposerRead::Unreadable).then_some(false)
    }
}

/// How many trailing non-empty rows can hold a permission prompt's options and hint.
const DIALOG_TAIL_ROWS: usize = 8;

#[cfg(test)]
#[path = "../../../tests/harness/agy_composer.rs"]
mod agy_composer;
