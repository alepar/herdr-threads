//! Captured native composer grammar and safe input recipe.
use crate::harness::{
    adapter::ComposerPolicy,
    composer::{self, ComposerRead},
    recipe::PokeCapabilities,
    sgr,
};
use std::ops::Range;
/// The shortest run of `─` taken for Claude's composer rule.
const MIN_RULE: usize = 10;
const CLAUDE_PROMPT: &str = "❯";
/// Why Claude composer text is never `Text`.
pub(crate) const CLAUDE_NOT_KNOWN_EMPTY: &str = "Claude composer text may be a prompt suggestion";
/// Claude's empty-composer placeholder rows, exact text. Only a captured
/// placeholder may be listed: `docs/evidence/poke-spike/findings.md` (Q2 table)
/// records `Try "how do I log an error?"`.
const CLAUDE_PLACEHOLDERS: &[&str] = &["Try \"how do I log an error?\""];

fn is_rule(line: &str) -> bool {
    line.chars().count() >= MIN_RULE && line.chars().all(|c| c == '─')
}

/// Display columns of a border line (`None` if any character has unknown width, e.g. controls).
/// Uses standard width so box-drawing `─` counts 1 column and CJK characters count 2, matching
/// Claude Code's terminal border layout.
fn border_display_width(line: &str) -> Option<usize> {
    use unicode_width::UnicodeWidthChar;
    line.chars().map(UnicodeWidthChar::width).sum()
}

/// Claude Code's titled top composer border (captured on 2.1.357 and 2.1.358 after `/branch` or
/// `/rename`): full-width matching `bottom_width`, ending in `" ─"`, and starting with either one
/// or more `─` followed by `' '` (`─+ <title> ─`) or — when a long title fills the border and is
/// truncated — a single `' '` before non-whitespace text ending in `"… ─"`.
fn is_titled_top_rule(line: &str, bottom_width: usize) -> bool {
    let Some(without_suffix) = line.strip_suffix(" ─") else {
        return false;
    };
    let rest = without_suffix.trim_start_matches('─');
    let leading_dashes = without_suffix.len() - rest.len();
    let Some(title) = rest.strip_prefix(' ') else {
        return false;
    };
    if title.is_empty() || title.trim().is_empty() {
        return false;
    }
    if leading_dashes == 0 && (title.starts_with(char::is_whitespace) || !title.ends_with('…')) {
        return false;
    }
    border_display_width(line) == Some(bottom_width)
}

/// The composer's rows (prompt glyph and indent removed), the line range of
/// its body, and the rule width.
fn claude_rows(lines: &[&str]) -> Option<(Vec<String>, Range<usize>, usize)> {
    let bottom = lines.iter().rposition(|line| is_rule(line))?;
    let rule = lines[bottom].chars().count();
    let top = (0..bottom)
        .rev()
        .find(|&index| is_rule(lines[index]) || is_titled_top_rule(lines[index], rule))?;
    let body = &lines[top + 1..bottom];
    let first = body.first()?;
    let first = if *first == CLAUDE_PROMPT {
        String::new()
    } else {
        first.strip_prefix("❯ ")?.to_owned()
    };
    let mut rows = vec![first];
    for line in &body[1..] {
        match line.strip_prefix("  ") {
            Some(row) => rows.push(row.to_owned()),
            None if line.is_empty() => rows.push(String::new()),
            None => return None,
        }
    }
    // Trailing empty continuation rows are padding, not typed text.
    while rows.len() > 1 && rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    Some((rows, top + 1..bottom, rule))
}

/// `Some(true)`: empty; `Some(false)`: typed text; `None`: a placeholder-shaped
/// row that is not a captured placeholder, so emptiness cannot be decided.
fn claude_empty(rows: &[String]) -> Option<bool> {
    match rows {
        [only] if only.is_empty() || CLAUDE_PLACEHOLDERS.contains(&only.as_str()) => Some(true),
        [only] if only.starts_with("Try \"") => None,
        _ => Some(false),
    }
}

/// Why styled Claude composer text is neither empty nor a draft.
const CLAUDE_MIXED_STYLE: &str = "Claude composer text mixes dim and other styles";

/// How the composer's non-blank characters are drawn.
enum RowStyle {
    /// No character: an empty composer.
    Blank,
    /// Every character dim and nothing else: a placeholder or prompt suggestion.
    Dim,
    /// Every character in the default rendition: typed text.
    Plain,
    Mixed,
}

/// The style of `rows`, each read from its screen line past the two-column
/// lead (`❯ ` or the continuation indent). `None` when the prompt glyph is
/// dim: a dimmed composer may hold typed text drawn dim.
fn claude_row_style(
    screen: &[sgr::StyledLine],
    rows: &[String],
    body: &Range<usize>,
) -> Option<RowStyle> {
    if screen[body.start].styles.first()?.is_dim() {
        return None;
    }
    let mut style = RowStyle::Blank;
    for (row, line) in rows.iter().zip(&screen[body.clone()]) {
        let cells = line.text.chars().zip(&line.styles).skip(2);
        for (_, cell) in cells
            .take(row.chars().count())
            .filter(|(c, _)| !c.is_whitespace())
        {
            style = match (style, cell.is_dim_only(), cell.is_plain()) {
                (RowStyle::Blank | RowStyle::Dim, true, _) => RowStyle::Dim,
                (RowStyle::Blank | RowStyle::Plain, _, true) => RowStyle::Plain,
                _ => return Some(RowStyle::Mixed),
            };
        }
    }
    Some(style)
}

/// Whether a running turn's `esc to interrupt` marker appears among the first
/// [`FOOTER_TAIL_ROWS`] non-empty footer rows below the composer's bottom rule.
fn has_interrupt_footer(lines: &[&str], body_end: usize) -> bool {
    lines
        .get(body_end + 1..)
        .into_iter()
        .flatten()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .take(FOOTER_TAIL_ROWS)
        .any(|line| line.contains("esc to interrupt"))
}

pub(super) struct NativeComposer;
impl ComposerPolicy for NativeComposer {
    /// Detection text cannot tell a suggestion or an uncaptured placeholder
    /// from a draft; the styled screen can.
    fn wants_styled(&self, detection: &ComposerRead) -> bool {
        match detection {
            ComposerRead::Unreadable => true,
            ComposerRead::Unsafe { reason, .. } => {
                *reason != "image placeholder in the composer"
                    && *reason != "pasted-text placeholder in the composer"
            }
            ComposerRead::Empty | ComposerRead::Text(_) => false,
        }
    }
    /// Dim-only text is a placeholder or prompt suggestion (empty), unstyled
    /// text a draft, anything else unsafe.
    fn read_styled(
        &self,
        screen: &[sgr::StyledLine],
        pane_width: Option<u16>,
    ) -> Option<ComposerRead> {
        let screen: Vec<sgr::StyledLine> = screen
            .iter()
            .map(|line| sgr::StyledLine {
                text: line.text.replace('\u{a0}', " "),
                styles: line.styles.clone(),
            })
            .collect();
        let raw: Vec<&str> = screen.iter().map(|line| line.text.as_str()).collect();
        let lines: Vec<&str> = raw.iter().map(|line| line.trim_end()).collect();
        let (rows, body, rule) = claude_rows(&lines)?;
        if has_interrupt_footer(&lines, body.end) {
            return Some(ComposerRead::Unreadable);
        }
        let empty = match claude_row_style(&screen, &rows, &body)? {
            RowStyle::Blank | RowStyle::Dim => true,
            RowStyle::Plain => false,
            RowStyle::Mixed => {
                return Some(ComposerRead::Unsafe {
                    text: rows.join("\n"),
                    reason: CLAUDE_MIXED_STYLE,
                });
            }
        };
        Some(composer::validate_rows(
            &raw,
            &lines,
            rows,
            body,
            pane_width.map(usize::from).or(Some(rule)),
            empty,
            CLAUDE_PROMPT,
        ))
    }
    fn read(&self, detection: &str, pane_width: Option<u16>) -> ComposerRead {
        let detection = detection.replace('\u{a0}', " ");
        let raw: Vec<&str> = detection.lines().collect();
        let lines: Vec<&str> = raw.iter().map(|line| line.trim_end()).collect();
        let Some((rows, body, rule)) = claude_rows(&lines) else {
            return ComposerRead::Unreadable;
        };
        if has_interrupt_footer(&lines, body.end) {
            return ComposerRead::Unreadable;
        }
        let Some(empty) = claude_empty(&rows) else {
            return ComposerRead::Unreadable;
        };
        let read = composer::validate_rows(
            &raw,
            &lines,
            rows,
            body,
            pane_width.map(usize::from).or(Some(rule)),
            empty,
            CLAUDE_PROMPT,
        );
        // Detection text cannot distinguish suggestions from drafts (ht-jf3):
        // from it, only captured empty markers may admit a poke and text is
        // never stashed; `read_styled` can tell them apart.
        match read {
            ComposerRead::Text(text) => ComposerRead::Unsafe {
                text,
                reason: CLAUDE_NOT_KNOWN_EMPTY,
            },
            read => read,
        }
    }
    fn capabilities(&self, installed: Option<&str>) -> PokeCapabilities {
        let Some(installed) = installed else {
            return PokeCapabilities::NONE;
        };
        super::recipe_for(installed)
            .map(|recipe| PokeCapabilities {
                composer_stash: recipe.profile.composer_stash,
            })
            .unwrap_or(PokeCapabilities::NONE)
    }
    fn clear_key(&self) -> &'static str {
        "ctrl+u"
    }
    fn restore_text(&self, saved: &str) -> String {
        saved.into()
    }
    fn recognizes_blocked_screens(&self) -> bool {
        true
    }
    /// A permission dialog: an `❯ N.` option row and the `Esc to cancel` footer among the last
    /// non-empty rows (`tests/fixtures/screen_blocked/claude/`). Otherwise a readable composer
    /// is not blocked; anything else cannot be told.
    fn screen_blocked(&self, screen: &str) -> Option<bool> {
        let screen = screen.replace('\u{a0}', " ");
        let tail: Vec<&str> = screen
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .rev()
            .take(DIALOG_TAIL_ROWS)
            .collect();
        let footer = tail.iter().any(|line| line.starts_with("Esc to cancel"));
        let option = tail.iter().any(|line| {
            line.strip_prefix("❯ ").is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_digit()) && rest.contains(". ")
            })
        });
        if footer && option {
            return Some(true);
        }
        let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
        claude_rows(&lines)
            .is_some_and(|(_, body, _)| !has_interrupt_footer(&lines, body.end))
            .then_some(false)
    }
    /// A running turn adds `esc to interrupt` among the footer rows below the composer
    /// (`tests/fixtures/screen_turn_running/claude/`). A readable composer without it is idle;
    /// anything else cannot be told.
    fn screen_turn_running(&self, screen: &str) -> Option<bool> {
        let screen = screen.replace('\u{a0}', " ");
        let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
        if let Some((_, body, _)) = claude_rows(&lines) {
            return Some(has_interrupt_footer(&lines, body.end));
        }
        lines
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .rev()
            .take(FOOTER_TAIL_ROWS)
            .any(|line| line.contains("esc to interrupt"))
            .then_some(true)
    }
}

/// How many trailing non-empty rows can hold a permission dialog's options and footer.
const DIALOG_TAIL_ROWS: usize = 16;
/// How many non-empty footer rows are scanned for `esc to interrupt`.
const FOOTER_TAIL_ROWS: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{harness::sgr, protocol::authority::Harness};

    macro_rules! capture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../docs/evidence/ansi-composer/captures/claude-2.1.309-",
                $name
            ))
        };
    }

    fn detection(text: &str) -> ComposerRead {
        composer::read_composer(Harness::Claude, text, None)
    }
    fn styled(screen: &str) -> Option<ComposerRead> {
        NativeComposer.read_styled(&sgr::parse(screen).expect("a styled capture"), None)
    }

    // Catches a dim prompt suggestion still refusing the fallback wake.
    #[test]
    fn captured_suggestion_and_placeholders_read_empty_when_styled() {
        for (plain, ansi) in [
            (
                capture!("suggestion.read-detection.txt"),
                capture!("suggestion.recent-ansi.txt"),
            ),
            (
                capture!("placeholder-uncaptured.read-detection.txt"),
                capture!("placeholder-uncaptured.visible-ansi.txt"),
            ),
        ] {
            let read = detection(plain);
            assert!(NativeComposer.wants_styled(&read), "{read:?}");
            assert_eq!(styled(ansi), Some(ComposerRead::Empty));
        }
        assert_eq!(
            detection(capture!("suggestion.read-detection.txt")),
            ComposerRead::Unsafe {
                text: "run the tests".into(),
                reason: CLAUDE_NOT_KNOWN_EMPTY
            }
        );
        // The captured placeholder is empty without a styled read.
        let read = detection(capture!("placeholder.read-detection.txt"));
        assert_eq!(read, ComposerRead::Empty);
        assert!(!NativeComposer.wants_styled(&read));
        assert_eq!(
            styled(capture!("placeholder.recent-ansi.txt")),
            Some(ComposerRead::Empty)
        );
    }

    // Catches a typed draft read as a suggestion.
    #[test]
    fn captured_unstyled_text_is_a_draft() {
        for (ansi, text) in [
            (capture!("draft.recent-ansi.txt"), "hello draft"),
            (capture!("typed-prefix.recent-ansi.txt"), "run"),
            (
                capture!("multiline-draft.recent-ansi.txt"),
                "line one\nline two",
            ),
        ] {
            assert_eq!(styled(ansi), Some(ComposerRead::Text(text.into())));
        }
    }

    fn screen(composer: &str) -> String {
        let rule = format!("\x1b[38;2;136;136;136m{}\x1b[0m", "─".repeat(80));
        format!("{rule}\r\n{composer}\r\n{rule}\r\n  footer\r\n")
    }

    #[test]
    fn mixed_or_dimmed_composers_are_never_empty() {
        let mixed = screen("❯\u{a0}typed \x1b[2mghost\x1b[0m");
        assert!(matches!(
            styled(&mixed),
            Some(ComposerRead::Unsafe { text, reason: CLAUDE_MIXED_STYLE }) if text == "typed ghost"
        ));
        let coloured = screen("❯\u{a0}\x1b[2;38;5;1mred dim\x1b[0m");
        assert!(matches!(
            styled(&coloured),
            Some(ComposerRead::Unsafe {
                reason: CLAUDE_MIXED_STYLE,
                ..
            })
        ));
        // A dim prompt glyph: the whole composer may be drawn dim, a draft too.
        assert_eq!(
            styled(&screen("\x1b[2m❯\u{a0}draft drawn dim\x1b[0m")),
            None
        );
        // No composer on the styled screen: the detection read stands.
        assert_eq!(styled("\x1b[1mWelcome\x1b[0m\r\n"), None);
        // Blank composer and a dim multi-row placeholder are empty.
        assert_eq!(styled(&screen("❯")), Some(ComposerRead::Empty));
        let rows = "❯\u{a0}\x1b[2mfirst\r\n  second\x1b[0m";
        assert_eq!(styled(&screen(rows)), Some(ComposerRead::Empty));
    }

    #[test]
    fn only_undecidable_detection_reads_ask_for_styles() {
        for read in [
            ComposerRead::Empty,
            ComposerRead::Text("x".into()),
            ComposerRead::Unsafe {
                text: "x".into(),
                reason: "image placeholder in the composer",
            },
        ] {
            assert!(!NativeComposer.wants_styled(&read), "{read:?}");
        }
    }

    macro_rules! blocked_fixture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../tests/fixtures/screen_blocked/claude/",
                $name,
                ".txt"
            ))
        };
    }

    // Catches an approval dialog read as typeable, or an idle composer read as blocked.
    #[test]
    fn screen_blocked_recognizes_approval_dialogs_and_idle_composers() {
        assert_eq!(
            NativeComposer.screen_blocked(blocked_fixture!("approval")),
            Some(true)
        );
        assert_eq!(
            NativeComposer.screen_blocked(blocked_fixture!("approval-plain")),
            Some(true)
        );
        assert_eq!(
            NativeComposer.screen_blocked(blocked_fixture!("idle")),
            Some(false)
        );
        assert_eq!(NativeComposer.screen_blocked("not a claude screen"), None);
    }

    macro_rules! running_fixture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../tests/fixtures/screen_turn_running/claude/",
                $name,
                ".txt"
            ))
        };
    }

    // Catches a running turn read as idle (a wake typed into it) or an idle composer read as
    // running (a stale busy never cleared).
    #[test]
    fn screen_turn_running_recognizes_the_interrupt_footer() {
        assert_eq!(
            NativeComposer.screen_turn_running(running_fixture!("running")),
            Some(true)
        );
        assert_eq!(
            NativeComposer.screen_turn_running(running_fixture!("idle")),
            Some(false)
        );
        assert_eq!(
            NativeComposer.screen_turn_running("not a claude screen"),
            None
        );
    }

    #[test]
    fn screen_turn_running_finds_interrupt_above_custom_statusline() {
        let rule = "─".repeat(80);
        let screen = format!(
            "{rule}\n❯\u{a0}\n{rule}\n  esc to interrupt\n  custom statusline row 1\n  model usage banner\n"
        );
        assert_eq!(NativeComposer.screen_turn_running(&screen), Some(true));
    }

    #[test]
    fn wrapped_eighty_column_approval_dialog_stays_blocked() {
        let wrapped_approval = "\
────────────────────────────────────────────────────────────────────────────────
 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and switch to auto mode · auto mode handles these prompts for you in
      this repository across sessions
   3. Yes, and always allow commands matching 'herdr-threads --state-dir ...'
      for the remainder of this session
   4. No, tell Claude what to do instead and explain why we should skip this
      step safely

 Esc to cancel · Tab to amend
 statusline: Opus 5.5 · 12% context
 extra statusline row
";
        assert_eq!(NativeComposer.screen_blocked(wrapped_approval), Some(true));
    }

    fn titled_top(title: &str, width: usize) -> String {
        let suffix = format!(" {title} ─");
        let suffix_cols = border_display_width(&suffix).expect("finite title width");
        assert!(suffix_cols < width, "title too wide for {width}");
        format!("{}{suffix}", "─".repeat(width - suffix_cols))
    }

    fn titled_screen(top: &str, composer: &str, width: usize) -> String {
        let bottom = "─".repeat(width);
        format!("{top}\n{composer}\n{bottom}\n  footer\n")
    }

    fn styled_titled_screen(top: &str, composer: &str, width: usize) -> String {
        let bottom = "─".repeat(width);
        format!(
            "\x1b[0m\x1b[38;2;136;136;136m{top}\x1b[0m\r\n{composer}\r\n\x1b[0m\x1b[38;2;136;136;136m{bottom}\x1b[0m\r\n  footer\r\n"
        )
    }

    // Catches titled top borders (/branch, /rename) failing as Unreadable while preserving drafts.
    #[test]
    fn titled_top_rule_recognizes_empty_composers_and_preserves_drafts() {
        // Exact 158-column production shape (Mac fixture mQ0VDBxL8vXD): titled top, custom status,
        // auto mode footer, green update notice above top.
        let w = 158;
        let top_158 = titled_top("Branched session (Branch 2)", w);
        let bottom_158 = "─".repeat(w);
        let status_158 = format!("  {} 12%", "░".repeat(20));
        let auto_158 = "  ⏵⏵ auto mode on · ? for shortcuts";
        let notice = "                                                                                                                  Update available · run claude update";
        let empty_158_plain =
            format!("{notice}\n{top_158}\n❯\n{bottom_158}\n{status_158}\n{auto_158}\n");
        assert_eq!(detection(&empty_158_plain), ComposerRead::Empty);
        let empty_158_ansi = format!(
            "\x1b[32m{notice}\x1b[0m\r\n\x1b[38;2;136;136;136m{top_158}\x1b[0m\r\n❯\u{a0}\x1b[0m\x1b[7m \x1b[0m\r\n\x1b[38;2;136;136;136m{bottom_158}\x1b[0m\r\n\x1b[38;5;8m{status_158}\x1b[0m\r\n\x1b[38;2;168;168;168m{auto_158}\x1b[0m\r\n"
        );
        assert_eq!(styled(&empty_158_ansi), Some(ComposerRead::Empty));

        // Literal dot draft (❯\u{a0}., default fg) must never read Empty or Unreadable.
        let dot_158_plain =
            format!("{notice}\n{top_158}\n❯\u{a0}.\n{bottom_158}\n{status_158}\n{auto_158}\n");
        assert_eq!(
            detection(&dot_158_plain),
            ComposerRead::Unsafe {
                text: ".".into(),
                reason: CLAUDE_NOT_KNOWN_EMPTY
            }
        );
        assert!(NativeComposer.wants_styled(&detection(&dot_158_plain)));
        let dot_158_ansi = format!(
            "\x1b[32m{notice}\x1b[0m\r\n\x1b[38;2;136;136;136m{top_158}\x1b[0m\r\n❯\u{a0}.\x1b[0m\x1b[7m \x1b[0m\r\n\x1b[38;2;136;136;136m{bottom_158}\x1b[0m\r\n\x1b[38;5;8m{status_158}\x1b[0m\r\n"
        );
        // Trailing reverse-video block cursor space on the dot line stays non-empty (HumanInput).
        let dot_styled = styled(&dot_158_ansi).expect("titled styled composer parses");
        assert!(
            matches!(
                &dot_styled,
                ComposerRead::Text(t) | ComposerRead::Unsafe { text: t, .. } if t == "."
            ),
            "dot draft must remain non-empty: {dot_styled:?}"
        );
        assert_eq!(
            composer::observed_ui(Some("idle"), Some(&dot_styled)),
            crate::ports::HostUiState::HumanInput
        );
        // Plain default-fg dot without trailing cursor space reads exact Text(".").
        let dot_clean_ansi = styled_titled_screen(&top_158, "❯\u{a0}.", w);
        assert_eq!(
            styled(&dot_clean_ansi),
            Some(ComposerRead::Text(".".into()))
        );

        // Dim prompt suggestion in a titled composer reads Empty via styled screen.
        let suggestion_ansi =
            styled_titled_screen(&top_158, "❯\u{a0}\x1b[2mrun the tests\x1b[0m", w);
        assert_eq!(styled(&suggestion_ansi), Some(ComposerRead::Empty));

        // Multiline draft in a titled composer stays HumanInput (never Empty).
        let multi_plain = titled_screen(&top_158, "❯\u{a0}first line\n  second line", w);
        assert_eq!(
            detection(&multi_plain),
            ComposerRead::Unsafe {
                text: "first line\nsecond line".into(),
                reason: CLAUDE_NOT_KNOWN_EMPTY
            }
        );
        let multi_ansi = styled_titled_screen(&top_158, "❯\u{a0}first line\r\n  second line", w);
        assert_eq!(
            styled(&multi_ansi),
            Some(ComposerRead::Text("first line\nsecond line".into()))
        );
    }

    // Boundary shapes captured on real Claude 2.1.358: 1-char, CJK wide-char, full-width
    // truncated long title (0 leading dashes, single leading space, ending in `… ─`), and an
    // earlier pure-dash rule in transcript history above the titled composer.
    #[test]
    fn titled_top_rule_handles_short_cjk_truncated_and_prior_transcript_rules() {
        let w = 119;
        let short_top = titled_top("x", w);
        let cjk_top = titled_top("日本語 (Branch 2) ─ test", w);
        assert_eq!(cjk_top.chars().count(), 116);
        assert_eq!(border_display_width(&cjk_top), Some(w));
        let truncated_top = " This is an extraordinarily long session title that definitely exceeds one hundred and twenty terminal columns to se… ─";
        assert_eq!(border_display_width(truncated_top), Some(w));

        for top in [short_top.as_str(), cjk_top.as_str(), truncated_top] {
            let plain = titled_screen(top, "❯", w);
            assert_eq!(detection(&plain), ComposerRead::Empty, "top={top:?}");
            let ansi = styled_titled_screen(top, "❯\u{a0}\x1b[0m\x1b[7m \x1b[0m", w);
            assert_eq!(styled(&ansi), Some(ComposerRead::Empty), "top={top:?}");
            let dot = styled_titled_screen(top, "❯\u{a0}.", w);
            assert_eq!(
                styled(&dot),
                Some(ComposerRead::Text(".".into())),
                "top={top:?}"
            );
        }

        // An earlier markdown horizontal rule in the transcript must not hijack the titled top.
        let prior_hr = "─".repeat(w);
        let with_prior_hr = format!(
            "{prior_hr}\nassistant markdown above\n\n{cjk_top}\n❯\n{}\n  footer\n",
            "─".repeat(w)
        );
        assert_eq!(detection(&with_prior_hr), ComposerRead::Empty);

        // screen_blocked and screen_turn_running recognize titled composers too.
        let titled_idle = titled_screen(&cjk_top, "❯", w);
        assert_eq!(NativeComposer.screen_blocked(&titled_idle), Some(false));
        assert_eq!(
            NativeComposer.screen_turn_running(&titled_idle),
            Some(false)
        );
        let titled_running = format!(
            "{cjk_top}\n❯\n{}\n  esc to interrupt\n  statusline\n",
            "─".repeat(w)
        );
        assert_eq!(
            NativeComposer.screen_turn_running(&titled_running),
            Some(true)
        );
    }

    // Negative / adversarial boundaries: malformed, wrong-width, indented, blank-title,
    // control-containing, or non-composer lines must stay Unreadable (never Empty).
    #[test]
    fn non_composer_and_malformed_titled_lines_stay_unreadable() {
        let w = 80;
        let bottom = "─".repeat(w);
        let negatives = [
            // Too short / wrong width relative to bottom rule
            format!("─── short title ─\n❯\n{bottom}\n"),
            // Wrong width (1 column off)
            format!("{} title ─\n❯\n{bottom}\n", "─".repeat(w - 9)),
            // Two-space indented line ending with `… ─` (could appear in a multiline draft)
            format!("  {}… ─\n❯\n{bottom}\n", "a".repeat(w - 5)),
            // Prose with single leading space and ` ─` but not truncated (`…`)
            format!(" {} ─\n❯\n{bottom}\n", "a".repeat(w - 3)),
            // Whitespace-only title
            format!("{}     ─\n❯\n{bottom}\n", "─".repeat(w - 6)),
            // Missing space before trailing `─`
            format!("{} title─\n❯\n{bottom}\n", "─".repeat(w - 7)),
            // Missing space after leading `─`
            format!("{}title ─\n❯\n{bottom}\n", "─".repeat(w - 7)),
            // Control character inside title
            format!("{} a\x07b ─\n❯\n{bottom}\n", "─".repeat(w - 6)),
            // Single titled top rule with an approval dialog and no bottom rule
            format!(
                "{}\n Do you want to proceed?\n ❯ 1. Yes\n Esc to cancel\n",
                titled_top("Branched session (Branch 2)", w)
            ),
        ];
        for screen in &negatives {
            assert_eq!(
                detection(screen),
                ComposerRead::Unreadable,
                "must stay Unreadable: {screen:?}"
            );
        }
        // The approval dialog under a titled top rule must still be detected as blocked.
        let titled_approval = negatives.last().unwrap();
        assert_eq!(NativeComposer.screen_blocked(titled_approval), Some(true));
    }

    // Catches uncaptured `Try "..."` placeholders returning None from screen_blocked/screen_turn_running
    // (blocking tmux before read_styled runs), wrapped/trailing-space dim suggestions bypassing
    // wants_styled, blank continuation rows returning Unreadable, and running turns reading Empty.
    #[test]
    fn uncaptured_try_placeholder_wrapped_suggestions_blank_continuations_and_running_footer() {
        use crate::harness::{composer::read_composer_with, registry::builtins};
        let registry = builtins();

        // 1. Uncaptured `Try "..."` is a recognized idle composer box (not blocked, not running),
        // so tmux reaches styled refinement instead of short-circuiting to WakeBlock::Unreadable.
        let uncaptured_plain = capture!("placeholder-uncaptured.read-detection.txt");
        assert_eq!(NativeComposer.screen_blocked(uncaptured_plain), Some(false));
        assert_eq!(
            NativeComposer.screen_turn_running(uncaptured_plain),
            Some(false)
        );
        // Without styles it still fails closed as Unreadable.
        assert_eq!(detection(uncaptured_plain), ComposerRead::Unreadable);

        // 2. Long/wrapped and trailing-space dim suggestions must ask for styles and read Empty,
        // while identical plain-styled drafts must remain Unsafe (never Empty).
        let w = 80;
        let rule = "─".repeat(w);
        let long_text = "x".repeat(w - 8); // within WRAP_MARGIN=12 => soft-wrap Unsafe in detection
        let long_plain = format!("{rule}\n❯\u{a0}{long_text}\n{rule}\n  footer\n");
        let long_dim_ansi = screen(&format!("❯\u{a0}\x1b[2m{long_text}\x1b[0m"));
        let long_typed_ansi = screen(&format!("❯\u{a0}{long_text}"));
        let long_read = detection(&long_plain);
        assert!(NativeComposer.wants_styled(&long_read), "{long_read:?}");
        assert_eq!(
            read_composer_with(registry, Harness::Claude, &long_plain, Some(80), || {
                Ok::<_, ()>(sgr::parse(&long_dim_ansi))
            })
            .unwrap(),
            ComposerRead::Empty
        );
        assert!(matches!(
            read_composer_with(registry, Harness::Claude, &long_plain, Some(80), || {
                Ok::<_, ()>(sgr::parse(&long_typed_ansi))
            })
            .unwrap(),
            ComposerRead::Unsafe { .. }
        ));

        let wrapped_try_plain = format!(
            "{rule}\n❯\u{a0}Try \"first wrapped line that hits wrap margin near width\"\n  second line\"\n{rule}\n  footer\n"
        );
        let wrapped_try_ansi = screen(
            "❯\u{a0}\x1b[2mTry \"first wrapped line that hits wrap margin near width\"\r\n  second line\"\x1b[0m",
        );
        assert_eq!(
            read_composer_with(
                registry,
                Harness::Claude,
                &wrapped_try_plain,
                Some(80),
                || { Ok::<_, ()>(sgr::parse(&wrapped_try_ansi)) }
            )
            .unwrap(),
            ComposerRead::Empty
        );

        let trailing_plain = format!("{rule}\n❯\u{a0}run the tests  \n{rule}\n  footer\n");
        let trailing_dim_ansi = screen("❯\u{a0}\x1b[2mrun the tests  \x1b[0m");
        let trailing_typed_ansi = screen("❯\u{a0}run the tests  ");
        assert_eq!(
            read_composer_with(registry, Harness::Claude, &trailing_plain, Some(80), || {
                Ok::<_, ()>(sgr::parse(&trailing_dim_ansi))
            })
            .unwrap(),
            ComposerRead::Empty
        );
        assert!(matches!(
            read_composer_with(registry, Harness::Claude, &trailing_plain, Some(80), || {
                Ok::<_, ()>(sgr::parse(&trailing_typed_ansi))
            })
            .unwrap(),
            ComposerRead::Unsafe { .. }
        ));

        // 3. Blank continuation rows inside composer rules (padding or blank paragraph line).
        let padded_empty = format!("{rule}\n❯\n\n{rule}\n  footer\n");
        assert_eq!(detection(&padded_empty), ComposerRead::Empty);
        let blank_para_plain = format!("{rule}\n❯\u{a0}first\n\n  second\n{rule}\n  footer\n");
        assert_eq!(
            detection(&blank_para_plain),
            ComposerRead::Unsafe {
                text: "first\n\nsecond".into(),
                reason: CLAUDE_NOT_KNOWN_EMPTY
            }
        );
        let blank_para_ansi = screen("❯\u{a0}first\r\n\r\n  second");
        assert_eq!(
            styled(&blank_para_ansi),
            Some(ComposerRead::Text("first\n\nsecond".into()))
        );

        // 4. Running turn footer (`esc to interrupt`) must not read Empty in read() or read_styled().
        let running = running_fixture!("running");
        assert_eq!(detection(running), ComposerRead::Unreadable);
        assert_eq!(NativeComposer.screen_turn_running(running), Some(true));
        assert_eq!(NativeComposer.screen_blocked(running), None);
        let running_ansi = format!(
            "\x1b[38;2;136;136;136m{rule}\x1b[0m\r\n❯\u{a0}\r\n\x1b[38;2;136;136;136m{rule}\x1b[0m\r\n  esc to interrupt\r\n"
        );
        assert_eq!(styled(&running_ansi), Some(ComposerRead::Unreadable));
    }
}
