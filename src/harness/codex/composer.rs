//! Captured native composer grammar and safe input recipe.
use crate::harness::{
    adapter::ComposerPolicy,
    composer::{self, ComposerRead},
    recipe::PokeCapabilities,
    sgr,
};
use std::ops::Range;
use unicode_width::UnicodeWidthChar;

const CODEX_PROMPT: &str = "›";
/// Codex's empty-composer placeholder, exact text: the main conversation's (Codex 0.163
/// `chatwidget/constructor.rs` `PLACEHOLDER`; captured in `docs/evidence/ansi-composer/`).
/// A `/side` chat's placeholder (`SIDE_PLACEHOLDER`, see `CODEX_SIDE_PLACEHOLDER`) is deliberately
/// absent: the side chat is not the wake target (the root session is), so a side composer reads as
/// text and a native wake owed meanwhile is refused before sending and retried on the refusal
/// backoff until the side chat closes; a queue wake classifies it as an idle placeholder
/// (`is_idle_placeholder`). The sub-agent view's placeholder is absent too: Codex blocks
/// a typed submit there.
const CODEX_PLACEHOLDERS: &[&str] = &["Ask Codex to do anything"];
/// The `/side` chat's empty composer (Codex 0.163 `SIDE_PLACEHOLDER`); absent from
/// `CODEX_PLACEHOLDERS` on purpose, see there.
const CODEX_SIDE_PLACEHOLDER: &str = "Ask a follow-up question";
/// The sub-agent view's disabled composer placeholder (absent from `CODEX_PLACEHOLDERS` on
/// purpose: Codex blocks a typed submit there).
const CODEX_SUBAGENT_DISABLED: &str = "Viewing sub-agent — direct input is disabled";
/// Why styled Codex composer text is neither empty nor a pure draft.
const CODEX_MIXED_STYLE: &str = "Codex composer text mixes dim and other styles";

fn is_side_placeholder_text(text: &str) -> bool {
    text.split_whitespace()
        .eq(CODEX_SIDE_PLACEHOLDER.split_whitespace())
}

fn is_fixed_non_empty_placeholder_text(text: &str) -> bool {
    is_side_placeholder_text(text)
        || text
            .split_whitespace()
            .eq(CODEX_SUBAGENT_DISABLED.split_whitespace())
}

fn is_fixed_non_empty_placeholder(rows: &[String]) -> bool {
    is_fixed_non_empty_placeholder_text(&rows.join(" "))
}

/// Whether an empty line at `lines[blank_idx]` separates an earlier composer row from another
/// `"  "`-indented draft paragraph before a later blank line + `"  "`-indented status footer.
fn has_indented_paragraph_before_footer(lines: &[&str], blank_idx: usize) -> bool {
    let mut i = blank_idx;
    while i < lines.len() && lines[i].is_empty() {
        i += 1;
    }
    if i >= lines.len() || lines[i].strip_prefix("  ").is_none() {
        return false;
    }
    while i < lines.len() && lines[i].strip_prefix("  ").is_some() {
        i += 1;
    }
    if i >= lines.len() || !lines[i].is_empty() {
        return false;
    }
    while i < lines.len() && lines[i].is_empty() {
        i += 1;
    }
    lines
        .get(i)
        .is_some_and(|line| line.strip_prefix("  ").is_some())
}

/// The rows of the last `› ` composer: its first row and two-space rows until
/// the blank row preceding the footer.
fn codex_rows(lines: &[&str]) -> Option<(Vec<String>, Range<usize>)> {
    let start = lines
        .iter()
        .rposition(|line| line.strip_prefix("› ").is_some() || *line == CODEX_PROMPT)?;
    let first = lines[start]
        .strip_prefix("› ")
        .unwrap_or_default()
        .to_owned();
    let mut rows = vec![first];
    let mut end = start + 1;
    while end < lines.len() {
        let line = lines[end];
        if line.is_empty() {
            if has_indented_paragraph_before_footer(lines, end) {
                rows.push(String::new());
                end += 1;
                continue;
            }
            break;
        }
        match line.strip_prefix("  ") {
            Some(row) => rows.push(row.to_owned()),
            None => break,
        }
        end += 1;
    }
    Some((rows, start..end))
}

/// Locates `│` at terminal display column `target_col`, returning `(char_idx, byte_idx)`.
fn split_at_display_column(line: &str, target_col: usize) -> Option<(usize, usize)> {
    let mut col = 0;
    for (char_idx, (byte_idx, ch)) in line.char_indices().enumerate() {
        if ch == '│' && col == target_col {
            return Some((char_idx, byte_idx));
        }
        col += ch.width().unwrap_or(0);
        if col > target_col {
            break;
        }
    }
    None
}

/// Whole-buffer `│` divider column search.
fn find_divider_in(lines: &[&str]) -> Option<usize> {
    let mut dividers = std::collections::BTreeMap::<usize, usize>::new();
    for line in lines {
        let mut col = 0;
        for ch in line.chars() {
            if ch == '│' {
                *dividers.entry(col).or_default() += 1;
            }
            col += ch.width().unwrap_or(0);
        }
    }
    let non_blank = lines.iter().filter(|line| !line.trim().is_empty()).count();
    // The leftmost of the best-supported columns.
    let (column, rows) = dividers
        .into_iter()
        .rev()
        .max_by_key(|&(column, rows)| (rows, std::cmp::Reverse(column)))?;
    if rows < 3 || rows * 2 < non_blank {
        return None;
    }
    let side_composer = lines.iter().any(|line| {
        split_at_display_column(line, column).is_some_and(|(_, byte_idx)| {
            line[byte_idx + '│'.len_utf8()..].starts_with(CODEX_PROMPT)
        })
    });
    side_composer.then_some(column)
}

/// Fallback for `recent` ANSI captures whose single-pane scrollback above the live `/side`
/// viewport dilutes whole-buffer divider density: locate any `│›` column and check divider density
/// from the start of its contiguous split block down to the end of the buffer.
fn find_tail_divider_column(lines: &[&str]) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None;
    for (row_idx, line) in lines.iter().enumerate() {
        let mut col = 0;
        for (byte_idx, ch) in line.char_indices() {
            if ch == '│' && line[byte_idx + '│'.len_utf8()..].starts_with(CODEX_PROMPT) {
                let mut tail_start = row_idx;
                while tail_start > 0
                    && split_at_display_column(lines[tail_start - 1], col).is_some()
                {
                    tail_start -= 1;
                }
                let tail = &lines[tail_start..];
                let rows = tail
                    .iter()
                    .filter(|l| split_at_display_column(l, col).is_some())
                    .count();
                let non_blank = tail.iter().filter(|l| !l.trim().is_empty()).count();
                if rows >= 3 && rows * 2 >= non_blank {
                    let candidate = (rows, col);
                    if best.is_none_or(|(best_rows, best_col)| {
                        candidate.0 > best_rows
                            || (candidate.0 == best_rows && candidate.1 < best_col)
                    }) {
                        best = Some(candidate);
                    }
                }
            }
            col += ch.width().unwrap_or(0);
        }
    }
    best.map(|(_, col)| col)
}

/// The display column of the side-by-side `│` divider, or `None` for a single-pane screen.
fn find_divider_column(lines: &[&str]) -> Option<usize> {
    find_divider_in(lines).or_else(|| find_tail_divider_column(lines))
}

/// Codex's side-by-side layout: a wide terminal shows the root conversation and the `/side` chat
/// in two panes split by `│` (observed live on 0.172.0, ht-z41e.43), so the composer row reads
/// `›  ...  │› Ask a follow-up question`. The divider is the display column that holds a `│` on
/// at least three rows and on at least half of the non-blank rows, and the screen is split when a
/// row to its right starts with the side pane's own composer prompt. The two composers need not
/// share a row: each pane draws its composer below its own content and the narrower one wraps its
/// footer onto more rows (ht-z41e.53). The screen is cut at the divider's display column into the
/// root pane and the side pane (a row without the divider there keeps its text in the root pane).
/// `None` for an ordinary single-pane screen.
fn split_panes(detection: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = detection.lines().collect();
    let column = find_divider_column(&lines)?;
    let (mut root, mut side) = (
        Vec::with_capacity(lines.len()),
        Vec::with_capacity(lines.len()),
    );
    for line in lines {
        if let Some((_, byte_idx)) = split_at_display_column(line, column) {
            root.push(line[..byte_idx].trim_end().to_owned());
            side.push(line[byte_idx + '│'.len_utf8()..].to_owned());
        } else {
            root.push(line.to_owned());
            side.push(String::new());
        }
    }
    Some((root.join("\n"), side.join("\n")))
}

/// Splits a styled screen at the side-by-side divider display column while keeping cell styles.
fn split_styled_panes(
    screen: &[sgr::StyledLine],
) -> Option<(Vec<sgr::StyledLine>, Vec<sgr::StyledLine>)> {
    let lines: Vec<&str> = screen.iter().map(|line| line.text.as_str()).collect();
    let column = find_divider_column(&lines)?;
    let (mut root, mut side) = (
        Vec::with_capacity(screen.len()),
        Vec::with_capacity(screen.len()),
    );
    for line in screen {
        if let Some((char_idx, byte_idx)) = split_at_display_column(&line.text, column) {
            let trimmed_root = line.text[..byte_idx].trim_end();
            let root_chars = trimmed_root.chars().count();
            root.push(sgr::StyledLine {
                text: trimmed_root.to_owned(),
                styles: line.styles[..root_chars].to_vec(),
            });
            side.push(sgr::StyledLine {
                text: line.text[byte_idx + '│'.len_utf8()..].to_owned(),
                styles: line.styles[char_idx + 1..].to_vec(),
            });
        } else {
            root.push(line.clone());
            side.push(sgr::StyledLine {
                text: String::new(),
                styles: Vec::new(),
            });
        }
    }
    Some((root, side))
}

fn is_working_line(line: &str) -> bool {
    let line = line.trim();
    line.trim_start_matches('•')
        .trim_start()
        .starts_with("Working (")
        && line.contains("esc to interrupt")
}

fn has_working_line(lines: &[&str], composer_start: Option<usize>) -> bool {
    let search = match composer_start {
        Some(start) => &lines[..start],
        None => lines,
    };
    search
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .rev()
        .take(WORKING_TAIL_ROWS)
        .any(is_working_line)
}

/// Whether the last composer on a single-pane screen is followed by a blank row and Codex's
/// status footer (`  <model ...> · ... · <path>`, or wrapped with `  <path>` on the next row,
/// where `<path>` starts with `~` or `/`).
fn composer_over_footer(detection: &str) -> bool {
    let detection = detection.replace('\u{a0}', " ");
    let lines: Vec<&str> = detection.lines().map(str::trim_end).collect();
    let Some((_, body)) = codex_rows(&lines) else {
        return false;
    };
    let (Some(&""), Some(footer)) = (lines.get(body.end), lines.get(body.end + 1)) else {
        return false;
    };
    let Some(footer) = footer.strip_prefix("  ") else {
        return false;
    };
    let mut segments = footer.split(" · ");
    let Some(first) = segments.next() else {
        return false;
    };
    if first.trim().is_empty() {
        return false;
    }
    let rest: Vec<&str> = segments.collect();
    if rest
        .iter()
        .any(|seg| seg.starts_with('~') || seg.starts_with('/'))
    {
        return true;
    }
    !rest.is_empty()
        && lines
            .get(body.end + 2)
            .and_then(|next| next.strip_prefix("  "))
            .is_some_and(|next| next.starts_with('~') || next.starts_with('/'))
}

/// How the composer's non-blank characters are drawn.
enum RowStyle {
    Blank,
    /// Every character SGR 2 dim (with optional composer background): placeholder or autosuggest.
    Dim,
    /// Every character default fg (with optional composer background): typed text.
    Plain,
    Mixed,
}

fn codex_row_style(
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
            style = match (
                style,
                cell.is_dim_ignoring_bg(),
                cell.is_plain_ignoring_bg(),
            ) {
                (RowStyle::Blank | RowStyle::Dim, true, _) => RowStyle::Dim,
                (RowStyle::Blank | RowStyle::Plain, _, true) => RowStyle::Plain,
                _ => return Some(RowStyle::Mixed),
            };
        }
    }
    Some(style)
}

/// Strips trailing box-fill whitespace cells that carry an explicit background colour, so
/// Codex's painted composer rectangle (`\x1b[48;2;...m   `) does not read as user-typed trailing
/// whitespace while unstyled trailing spaces keep triggering the safety guard.
fn strip_bg_trailing_whitespace(line: &sgr::StyledLine) -> &str {
    let mut end = line.text.len();
    for ((byte_idx, ch), style) in line.text.char_indices().rev().zip(line.styles.iter().rev()) {
        if ch.is_whitespace() && style.bg().is_some() {
            end = byte_idx;
        } else {
            break;
        }
    }
    &line.text[..end]
}

pub(super) struct NativeComposer;
impl NativeComposer {
    /// One single-pane screen.
    fn read_pane(&self, detection: &str, pane_width: Option<u16>) -> ComposerRead {
        let detection = detection.replace('\u{a0}', " ");
        let raw: Vec<&str> = detection.lines().collect();
        let lines: Vec<&str> = raw.iter().map(|line| line.trim_end()).collect();
        let Some((rows, body)) = codex_rows(&lines) else {
            return ComposerRead::Unreadable;
        };
        if !is_fixed_non_empty_placeholder(&rows) && has_working_line(&lines, Some(body.start)) {
            return ComposerRead::Unreadable;
        }
        let empty = rows.len() == 1 && CODEX_PLACEHOLDERS.contains(&rows[0].as_str());
        composer::validate_rows(
            &raw,
            &lines,
            rows,
            body,
            pane_width.map(usize::from),
            empty,
            CODEX_PROMPT,
        )
    }

    fn read_styled_pane(
        &self,
        screen: &[sgr::StyledLine],
        pane_width: Option<u16>,
    ) -> Option<ComposerRead> {
        let raw: Vec<&str> = screen.iter().map(strip_bg_trailing_whitespace).collect();
        let lines: Vec<&str> = raw.iter().map(|line| line.trim_end()).collect();
        let (rows, body) = codex_rows(&lines)?;
        if is_fixed_non_empty_placeholder(&rows) {
            return Some(composer::validate_rows(
                &raw,
                &lines,
                rows,
                body,
                pane_width.map(usize::from),
                false,
                CODEX_PROMPT,
            ));
        }
        if has_working_line(&lines, Some(body.start)) {
            return Some(ComposerRead::Unreadable);
        }
        let empty = match codex_row_style(screen, &rows, &body)? {
            RowStyle::Blank | RowStyle::Dim => true,
            RowStyle::Plain => false,
            RowStyle::Mixed => {
                return Some(ComposerRead::Unsafe {
                    text: rows.join("\n"),
                    reason: CODEX_MIXED_STYLE,
                });
            }
        };
        Some(composer::validate_rows(
            &raw,
            &lines,
            rows,
            body,
            pane_width.map(usize::from),
            empty,
            CODEX_PROMPT,
        ))
    }
}
impl ComposerPolicy for NativeComposer {
    fn wants_styled(&self, detection: &ComposerRead) -> bool {
        match detection {
            ComposerRead::Text(text) => !is_fixed_non_empty_placeholder_text(text),
            ComposerRead::Unsafe { text, reason } => {
                !is_fixed_non_empty_placeholder_text(text)
                    && *reason != "image placeholder in the composer"
                    && *reason != "pasted-text placeholder in the composer"
            }
            ComposerRead::Empty | ComposerRead::Unreadable => false,
        }
    }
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
        let Some((root, side)) = split_styled_panes(&screen) else {
            return self.read_styled_pane(&screen, pane_width);
        };
        match self.read_styled_pane(&root, None)? {
            ComposerRead::Empty => self.read_styled_pane(&side, None),
            other => Some(other),
        }
    }
    fn read(&self, detection: &str, pane_width: Option<u16>) -> ComposerRead {
        let Some((root, side)) = split_panes(detection) else {
            return self.read_pane(detection, pane_width);
        };
        // The panes are narrower than the terminal: no width rule applies to either half. Typed
        // text in the root pane is the read; an empty root pane reads as the side pane (its
        // placeholder is what a queue wake admits, native typing refuses it as text).
        match self.read_pane(&root, None) {
            ComposerRead::Empty => self.read_pane(&side, None),
            other => other,
        }
    }
    /// The `/side` chat's empty composer (Codex 0.163 `SIDE_PLACEHOLDER`): a queue wake starts the
    /// root session's turn and leaves the side view untouched (spike S2/S4). The exact text is
    /// matched whatever `Unsafe` reason the read carries (the native host reads with no pane width).
    fn is_idle_placeholder(&self, text: &str) -> bool {
        is_side_placeholder_text(text)
    }
    /// A draft in Codex's composer is followed by one blank row and the status footer
    /// `  <model> <effort> · <cwd>` (`docs/evidence/codex-queue-draft/`, Codex 0.172.0). The
    /// `/model` picker and similar views draw their selected row with the same `› ` glyph but end
    /// in a key-hint footer (`enter select · esc back`), so they never pass. A split `/side`
    /// layout passes only when both panes show that footer. A custom statusline fails closed.
    fn queue_keeps_draft(&self, detection: &str) -> bool {
        match split_panes(detection) {
            Some((root, side)) => composer_over_footer(&root) && composer_over_footer(&side),
            None => composer_over_footer(detection),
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
    /// A running turn shows `Working (Ns • esc to interrupt)` among the rows above the composer
    /// (`tests/fixtures/screen_turn_running/codex/`). A readable composer without it is idle;
    /// anything else cannot be told.
    fn screen_turn_running(&self, screen: &str) -> Option<bool> {
        let screen = screen.replace('\u{a0}', " ");
        if let Some((root, side)) = split_panes(&screen) {
            let root_lines: Vec<&str> = root.lines().map(str::trim_end).collect();
            let side_lines: Vec<&str> = side.lines().map(str::trim_end).collect();
            let root_start = codex_rows(&root_lines).map(|(_, b)| b.start);
            let side_start = codex_rows(&side_lines).map(|(_, b)| b.start);
            if has_working_line(&root_lines, root_start)
                || has_working_line(&side_lines, side_start)
            {
                return Some(true);
            }
            return (self.read(&screen, None) != ComposerRead::Unreadable).then_some(false);
        }
        let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
        let composer_start = codex_rows(&lines).map(|(_, b)| b.start);
        if has_working_line(&lines, composer_start) {
            return Some(true);
        }
        (self.read(&screen, None) != ComposerRead::Unreadable).then_some(false)
    }
}

/// How many non-empty rows above the composer (or at the tail when no composer is shown) are
/// scanned for `• Working (Ns • esc to interrupt)`.
const WORKING_TAIL_ROWS: usize = 24;

#[cfg(test)]
mod tests {
    use super::NativeComposer;
    use crate::{
        harness::{
            adapter::ComposerPolicy,
            composer::{ComposerRead, read_composer},
        },
        protocol::authority::Harness,
    };

    macro_rules! capture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../docs/evidence/ansi-composer/captures/codex-0.163.0-",
                $name,
                ".read-detection.txt"
            ))
        };
    }

    // Catches a /side chat's placeholder read as an empty composer (a wake typed into the side chat).
    #[test]
    fn captured_side_placeholder_is_not_empty_and_a_side_draft_is_text() {
        let read = |text| read_composer(Harness::Codex, text, Some(120));
        assert_eq!(read(capture!("empty")), ComposerRead::Empty);
        assert_eq!(
            read(capture!("side")),
            ComposerRead::Text("Ask a follow-up question".into())
        );
        assert_eq!(
            read(capture!("draft")),
            ComposerRead::Text("hello draft".into())
        );
        assert_eq!(
            read(capture!("side-draft")),
            ComposerRead::Text("side draft".into())
        );
        assert_eq!(
            read("› Viewing sub-agent — direct input is disabled\n\n  footer\n"),
            ComposerRead::Text("Viewing sub-agent — direct input is disabled".into())
        );
    }

    // Catches the side-by-side layout (a wide terminal, captured live on 0.172.0, ht-z41e.43) read
    // as typed text: the divider and the other pane's text made every split screen non-empty, so a
    // queue wake beside an open /side chat was always refused. Root draft, side draft and a
    // placeholder-shaped draft in the root pane stay text.
    #[test]
    fn side_by_side_panes_read_per_pane() {
        let screen = |root: &str, side: &str| {
            let row = |l: &str, r: &str| format!("{l:<79}│{r}\n");
            let mut text = String::new();
            text += &row("• Accepted.", "• Waiting for background terminal (1m …");
            text += &row("", "  └ sleep 100");
            text += &row(root, side);
            text += &row("", "");
            text += &row(
                "  GPT-6.2-Sol default · ~/AleCode/herdr-threads/.worktrees/super-auto-per-seat-",
                "  GPT-6.2-Sol default · ~/AleCode/",
            );
            text += &row("  config-side-wake", "  ← for agents · ? for shortcuts");
            text
        };
        let read =
            |root: &str, side: &str| read_composer(Harness::Codex, &screen(root, side), Some(160));
        let side = ComposerRead::Text("Ask a follow-up question".into());
        let is_side = |read: ComposerRead| match read {
            ComposerRead::Text(t) | ComposerRead::Unsafe { text: t, .. } => {
                NativeComposer.is_idle_placeholder(&t)
            }
            _ => false,
        };
        // Empty root pane, side placeholder: the side placeholder (a queue wake admits it).
        assert!(is_side(read("›", "› Ask a follow-up question")), "{side:?}");
        // Empty root pane (its own placeholder), side placeholder: same.
        assert!(is_side(read(
            "› Ask Codex to do anything",
            "› Ask a follow-up question"
        )));
        // Root draft: text, never the side placeholder.
        let draft = read("› root draft", "› Ask a follow-up question");
        assert!(!is_side(draft.clone()));
        assert!(matches!(
            draft,
            ComposerRead::Text(ref t) | ComposerRead::Unsafe { text: ref t, .. } if t == "root draft"
        ));
        // Side draft: text, not the placeholder.
        let side_draft = read("›", "› side draft");
        assert!(!is_side(side_draft.clone()));
        assert!(matches!(
            side_draft,
            ComposerRead::Text(ref t) | ComposerRead::Unsafe { text: ref t, .. } if t == "side draft"
        ));
        // A single-pane draft that merely contains a divider is still read as one pane.
        assert!(!is_side(read_composer(
            Harness::Codex,
            "› a │ b\n\n  footer\n",
            Some(120)
        )));
    }

    // Catches the wide side-by-side layout (a 155-column pane, captured live on the shared Herdr
    // server, ht-z41e.53) refused as typed text: the narrower side pane wraps its footer onto more
    // rows, so its composer sits on a different row than the root's, no row carried both
    // prompts, the screen read as one pane and the divider `│` read as the root composer's text.
    #[test]
    fn side_by_side_panes_read_per_pane_when_the_composers_sit_on_different_rows() {
        const ROOT_WIDTH: usize = 103;
        // The root pane: history, then its composer row and a two-row footer. The side pane: its
        // forked history, then its composer row `side_composer` and a four-row footer.
        let screen = |root_composer: &str, side_composer: &str, side_offset: isize| {
            let mut root = vec![String::new(); 36];
            root[0] = "  >_ OpenAI Codex (v0.172.0)".into();
            root[10] = "• Accepted.".into();
            root[12] = "  Worked for 5s • 13:40".into();
            root[15] = root_composer.into();
            root[17] =
                "  GPT-6.2-Sol default · ~/AleCode/herdr-threads/.worktrees/super-auto-per-seat-"
                    .into();
            root[18] =
                "  config-side-wake/.worktrees/super-auto-per-seat-config-side-wake · Accept test"
                    .into();
            let mut side = vec![String::new(); 36];
            side[0] = " Run side-…×          +".into();
            side[2] = "› Side of wake-e2e: run inbox".into();
            side[10] = "• SIDE-QUEUE-DONE".into();
            let at = usize::try_from(15 + side_offset).unwrap();
            side[at] = side_composer.into();
            side[at + 2] = "  GPT-6.2-Sol default · ~/AleCode/".into();
            side[at + 3] = "  herdr-threads/.worktrees/super-auto-".into();
            side[at + 4] = "  per-seat-config-side-wake/.worktrees…".into();
            side[at + 5] = "  ← for agents · ? for shortcuts".into();
            root.iter()
                .zip(&side)
                .map(|(l, r)| format!("{l:<ROOT_WIDTH$}│{r}\n"))
                .collect::<String>()
        };
        let is_side = |read: ComposerRead| match read {
            ComposerRead::Text(t) | ComposerRead::Unsafe { text: t, .. } => {
                NativeComposer.is_idle_placeholder(&t)
            }
            _ => false,
        };
        let text_of = |read: ComposerRead| match read {
            ComposerRead::Text(t) | ComposerRead::Unsafe { text: t, .. } => t,
            other => panic!("no text in {other:?}"),
        };
        let read = |text: &str| read_composer(Harness::Codex, text, Some(155));
        for offset in [-2, 0, 2, 3] {
            let at = format!("side composer {offset} rows from the root's");
            let idle = screen("›", "› Ask a follow-up question", offset);
            assert!(is_side(read(&idle)), "{at}: {:?}", read(&idle));
            // A root draft stays text and is never the side placeholder.
            let draft = read(&screen(
                "› root draft",
                "› Ask a follow-up question",
                offset,
            ));
            assert_eq!(text_of(draft), "root draft", "{at}");
            // Both panes end in their status footer: a queue wake may proceed beside the draft.
            assert!(
                NativeComposer.queue_keeps_draft(&screen(
                    "› root draft",
                    "› Ask a follow-up question",
                    offset
                )),
                "{at}"
            );
            // A side draft stays text and is not the placeholder.
            let side_draft = read(&screen("›", "› side draft", offset));
            assert_eq!(text_of(side_draft), "side draft", "{at}");
        }
    }

    macro_rules! queue_capture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../docs/evidence/codex-queue-draft/codex-0.172.0-",
                $name,
                ".read-detection.txt"
            ))
        };
    }

    // Catches the `/model` picker (its selected row reads as typed text) admitted as a draft, which
    // would let a queue wake start a turn under an open picker; and a real draft (one or more
    // lines, a slash popup, a `/side` draft) refused, which blocks the queue on it (ht-162h).
    #[test]
    fn queue_keeps_draft_only_in_the_composer_over_its_status_footer() {
        for (name, screen) in [
            ("draft", queue_capture!("draft")),
            ("draft-multiline", queue_capture!("draft-multiline")),
            ("slash", queue_capture!("slash")),
            ("0.163 draft", capture!("draft")),
            ("0.163 side-draft", capture!("side-draft")),
        ] {
            assert!(
                matches!(
                    read_composer(Harness::Codex, screen, None),
                    ComposerRead::Text(_) | ComposerRead::Unsafe { .. }
                ),
                "{name}"
            );
            assert!(NativeComposer.queue_keeps_draft(screen), "{name}");
        }
        let picker = queue_capture!("model-picker");
        assert!(matches!(
            read_composer(Harness::Codex, picker, None),
            ComposerRead::Text(ref t) | ComposerRead::Unsafe { text: ref t, .. } if t.starts_with("1. ")
        ));
        for (name, screen) in [
            ("model picker", picker),
            ("unknown layout", "unknown layout"),
            ("no footer", "› draft\n"),
            (
                "footer not after a blank row",
                "› draft\n  GPT-6 low · ~/work\n",
            ),
            ("key hints", "› draft\n\n  enter select · esc back\n"),
            ("custom statusline", "› draft\n\n  main | 42% context\n"),
        ] {
            assert!(!NativeComposer.queue_keeps_draft(screen), "{name}");
        }
    }

    // Catches a side draft, a sub-agent row or the main placeholder classified as the side placeholder.
    #[test]
    fn side_placeholder_is_the_only_idle_placeholder() {
        let text_of = |r: ComposerRead| match r {
            ComposerRead::Text(t) | ComposerRead::Unsafe { text: t, .. } => t,
            other => panic!("no text in {other:?}"),
        };
        for width in [None, Some(120)] {
            let read = |text| read_composer(Harness::Codex, text, width);
            let side = text_of(read(capture!("side")));
            assert_eq!(side, "Ask a follow-up question");
            assert!(NativeComposer.is_idle_placeholder(&side), "{width:?}");
            for text in [
                text_of(read(capture!("draft"))),
                text_of(read(capture!("side-draft"))),
                text_of(read(
                    "› Viewing sub-agent — direct input is disabled\n\n  footer\n",
                )),
                "Ask Codex to do anything".to_owned(),
            ] {
                assert!(
                    !NativeComposer.is_idle_placeholder(&text),
                    "{width:?} {text:?}"
                );
            }
        }
        assert!(matches!(
            read_composer(Harness::Codex, capture!("side"), None),
            ComposerRead::Unsafe { .. }
        ));
        assert_eq!(
            read_composer(Harness::Codex, "unknown layout", None),
            ComposerRead::Unreadable
        );
    }

    macro_rules! running_fixture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../tests/fixtures/screen_turn_running/codex/",
                $name,
                ".txt"
            ))
        };
    }

    // Catches a working turn read as idle (a wake typed into it) or an idle composer read as
    // running (a stale busy never cleared).
    #[test]
    fn screen_turn_running_recognizes_the_working_line() {
        assert_eq!(
            NativeComposer.screen_turn_running(running_fixture!("running")),
            Some(true)
        );
        assert_eq!(
            NativeComposer.screen_turn_running(running_fixture!("idle")),
            Some(false)
        );
        assert_eq!(
            NativeComposer.screen_turn_running("not a codex screen"),
            None
        );
    }

    // Codex has no captured approval screen, so it keeps the `None` default (no wake).
    #[test]
    fn screen_blocked_is_unsupported() {
        assert_eq!(
            NativeComposer.screen_blocked("› Ask Codex to do anything\n"),
            None
        );
    }

    #[test]
    fn styled_autosuggest_reads_empty_while_bg_draft_stays_text_and_side_stays_nonempty() {
        use crate::harness::{composer::read_composer_with, registry::builtins, sgr};
        let registry = builtins();
        let footer = "  GPT-6.2-Sol low · ~/work\n";
        let bg_empty_plain = "› Ask Codex to do anything\n\n";
        let bg_autosuggest_plain = "› run cargo test --locked\n\n";
        let bg_autosuggest_ansi = format!(
            "\x1b[1m\x1b[48;2;55;54;52m›\x1b[0m \x1b[2m\x1b[48;2;55;54;52mrun cargo test --locked        \x1b[0m\r\n\r\n{footer}"
        );
        let read_styled = |plain: &str, ansi: &str, width: Option<u16>| {
            let parsed = sgr::parse(ansi).unwrap();
            read_composer_with(registry, Harness::Codex, plain, width, || {
                Ok::<_, ()>(Some(parsed))
            })
            .unwrap()
        };
        assert_eq!(
            read_styled(
                &format!("{bg_autosuggest_plain}{footer}"),
                &bg_autosuggest_ansi,
                Some(120)
            ),
            ComposerRead::Empty
        );
        assert_eq!(
            read_styled(
                &format!("{bg_empty_plain}{footer}"),
                "\x1b[1m\x1b[48;2;55;54;52m›\x1b[0m \x1b[2m\x1b[48;2;55;54;52mAsk Codex to do anything   \x1b[0m\r\n\r\n  GPT-6.2-Sol low · ~/work\n",
                Some(120)
            ),
            ComposerRead::Empty
        );
        // Typed user draft (non-dim plain fg on composer bg + bg-padded spaces) stays Text.
        let bg_draft_plain = format!("› hello draft\n\n{footer}");
        let bg_draft_ansi = format!(
            "\x1b[1m\x1b[48;2;55;54;52m›\x1b[0m \x1b[0m\x1b[48;2;55;54;52mhello draft              \x1b[0m\r\n\r\n{footer}"
        );
        assert_eq!(
            read_styled(&bg_draft_plain, &bg_draft_ansi, Some(120)),
            ComposerRead::Text("hello draft".into())
        );
        // Inline mixed typed text + dim autosuggest stays Unsafe (never Empty).
        let mixed_plain = format!("› git status\n\n{footer}");
        let mixed_ansi = format!(
            "\x1b[1m\x1b[48;2;55;54;52m›\x1b[0m \x1b[0m\x1b[48;2;55;54;52mgit \x1b[2mstatus               \x1b[0m\r\n\r\n{footer}"
        );
        assert!(matches!(
            read_styled(&mixed_plain, &mixed_ansi, Some(120)),
            ComposerRead::Unsafe { .. }
        ));
        // Even with dim SGR 2 styling in ANSI, /side placeholder and sub-agent disabled stay non-empty.
        assert_eq!(
            read_styled(
                capture!("side"),
                include_str!(
                    "../../../docs/evidence/ansi-composer/captures/codex-0.163.0-side.visible-ansi.txt"
                ),
                Some(120)
            ),
            ComposerRead::Text("Ask a follow-up question".into())
        );
        assert_eq!(
            read_styled(
                "› Viewing sub-agent — direct input is disabled\n\n  footer\n",
                "\x1b[1m›\x1b[0m \x1b[2mViewing sub-agent — direct input is disabled\x1b[0m\n\n  footer\n",
                Some(120)
            ),
            ComposerRead::Text("Viewing sub-agent — direct input is disabled".into())
        );
    }

    #[test]
    fn busy_screen_is_unreadable_in_read_and_deep_working_line_still_detected() {
        // An active turn showing `• Working (... esc to interrupt)` must not read Empty.
        assert_eq!(
            NativeComposer.read(running_fixture!("running"), None),
            ComposerRead::Unreadable
        );
        // Many queued messages + multiline draft + wrapped footer (> 8 trailing rows).
        let deep_running = concat!(
            "• Working (14s • esc to interrupt)\n\n",
            "• Messages to be submitted after next tool call\n",
            "  ↳ queued one\n",
            "  ↳ queued two\n",
            "  ↳ queued three\n",
            "  ↳ queued four\n\n",
            "› draft line one\n",
            "  draft line two\n",
            "  draft line three\n\n",
            "  GPT-6.2-Sol medium · Context 12% used\n",
            "  ~/work/project\n",
            "  ? for shortcuts\n",
        );
        assert_eq!(NativeComposer.screen_turn_running(deep_running), Some(true));
        assert_eq!(
            NativeComposer.read(deep_running, None),
            ComposerRead::Unreadable
        );
    }

    #[test]
    fn split_panes_uses_display_width_for_wide_left_content_and_checks_side_working() {
        use unicode_width::UnicodeWidthStr;
        let pad_col = |s: &str, target: usize| {
            let w = s.width();
            format!("{s}{}", " ".repeat(target - w))
        };
        let row = |l: &str, r: &str| format!("{}│{r}\n", pad_col(l, 79));
        let mut screen = String::new();
        screen += &row("• 漢字 wide one", "• Running side tool");
        screen += &row("  漢字 😀 wide two", "• Step two");
        screen += &row("  漢字 😀 漢字 three", "• Working (5s • esc to interrupt)");
        screen += &row("› 漢", "› Ask a follow-up question");
        screen += &row("", "");
        screen += &row(
            "  GPT-6.2-Sol default · ~/work",
            "  GPT-6.2-Sol default · ~/work",
        );
        // Must split cleanly without leaking `│` into root text.
        let read = read_composer(Harness::Codex, &screen, Some(160));
        assert_eq!(
            read,
            ComposerRead::Unsafe {
                text: "漢".into(),
                reason: "pane width unknown",
            }
        );
        // Right pane showing `• Working (...)` must report a running turn.
        assert_eq!(NativeComposer.screen_turn_running(&screen), Some(true));
    }

    // Catches multi-segment and wrapped Codex footers rejected by queue_keeps_draft,
    // wrapped non-empty placeholders misread as Empty on styled screens, leading-blank-line
    // drafts misread as Empty, and split_styled_panes diluted by recent scrollback.
    #[test]
    fn multi_segment_footers_wrapped_placeholders_blank_line_drafts_and_scrollback_splits() {
        use crate::harness::{composer::read_composer_with, registry::builtins, sgr};
        let registry = builtins();

        // 1. Committed multi-segment Codex footers and wrapped path footers must pass queue_keeps_draft.
        for (name, screen) in [
            (
                "q1-q2-single",
                include_str!(
                    "../../../docs/evidence/poke-spike/captures/codex-q1-q2-single.read-detection.txt"
                ),
            ),
            (
                "q2-wrap",
                include_str!(
                    "../../../docs/evidence/poke-spike/captures/codex-q2-wrap.read-detection.txt"
                ),
            ),
            (
                "q-cycle-1-draft",
                include_str!(
                    "../../../docs/evidence/poke-spike/captures/codex-q-cycle-1-draft.read-detection.txt"
                ),
            ),
            (
                "wrapped path footer",
                "› hello draft\n\n  GPT-6.2-Sol medium · Context 12% used\n  ~/work/project\n",
            ),
        ] {
            assert!(
                NativeComposer.queue_keeps_draft(screen),
                "multi-segment/wrapped footer must pass queue_keeps_draft: {name}"
            );
        }

        // 2. Wrapped sub-agent disabled and /side placeholders must never read Empty when styled dim.
        let wrapped_subagent_plain =
            "› Viewing sub-agent — direct input is\n  disabled\n\n  GPT-6.2-Sol low · ~/work\n";
        let wrapped_subagent_ansi = concat!(
            "\x1b[1m›\x1b[0m \x1b[2mViewing sub-agent — direct input is\x1b[0m\r\n",
            "  \x1b[2mdisabled\x1b[0m\r\n\r\n",
            "  GPT-6.2-Sol low · ~/work\r\n",
        );
        let subagent_read = read_composer_with(
            registry,
            Harness::Codex,
            wrapped_subagent_plain,
            Some(40),
            || Ok::<_, ()>(sgr::parse(wrapped_subagent_ansi)),
        )
        .unwrap();
        assert_ne!(
            subagent_read,
            ComposerRead::Empty,
            "wrapped disabled sub-agent placeholder must never read Empty"
        );

        let wrapped_side_plain = "› Ask a follow-up\n  question\n\n  GPT-6.2-Sol low · ~/work\n";
        let wrapped_side_ansi = concat!(
            "\x1b[1m›\x1b[0m \x1b[2mAsk a follow-up\x1b[0m\r\n",
            "  \x1b[2mquestion\x1b[0m\r\n\r\n",
            "  GPT-6.2-Sol low · ~/work\r\n",
        );
        let side_read = read_composer_with(
            registry,
            Harness::Codex,
            wrapped_side_plain,
            Some(22),
            || Ok::<_, ()>(sgr::parse(wrapped_side_ansi)),
        )
        .unwrap();
        assert_ne!(
            side_read,
            ComposerRead::Empty,
            "wrapped /side placeholder must never read Empty"
        );
        if let ComposerRead::Text(ref t) | ComposerRead::Unsafe { text: ref t, .. } = side_read {
            assert!(NativeComposer.is_idle_placeholder(t), "{t:?}");
        } else {
            panic!("expected non-empty side read, got {side_read:?}");
        }

        // 3. Leading-blank-line draft and blank-paragraph multiline draft must never read Empty,
        // while genuine bare empty `›` over a footer stays Empty.
        let leading_blank_draft = "›\n\n  actual draft\n\n  GPT-6.2-Sol low · ~/work\n";
        assert_eq!(
            read_composer(Harness::Codex, leading_blank_draft, Some(80)),
            ComposerRead::Text("\n\nactual draft".into())
        );
        assert!(NativeComposer.queue_keeps_draft(leading_blank_draft));

        let blank_para_draft = "› first para\n\n  second para\n\n  GPT-6.2-Sol low · ~/work\n";
        assert_eq!(
            read_composer(Harness::Codex, blank_para_draft, Some(80)),
            ComposerRead::Text("first para\n\nsecond para".into())
        );
        assert!(NativeComposer.queue_keeps_draft(blank_para_draft));

        let bare_empty = "›\n\n  GPT-6.2-Sol low · ~/work\n  ← for agents · ? for shortcuts\n";
        assert_eq!(
            read_composer(Harness::Codex, bare_empty, Some(80)),
            ComposerRead::Empty
        );

        // 4. Split /side ANSI screen preceded by single-pane scrollback still splits cleanly.
        let mut plain_split = String::new();
        let mut ansi_split = String::new();
        for i in 0..50 {
            ansi_split.push_str(&format!("scrollback line {i} from before side chat\r\n"));
        }
        let pad = |s: &str| format!("{s:<60}");
        for (l, r) in [
            ("• Accepted.", "• Side ready"),
            ("", ""),
            ("› run cargo test", "› Ask a follow-up question"),
            ("", ""),
            ("  GPT-6.2-Sol low · ~/work", "  GPT-6.2-Sol low · ~/work"),
        ] {
            plain_split.push_str(&format!("{}│{r}\n", pad(l)));
        }
        ansi_split.push_str(&format!("{}│• Side ready\r\n", pad("• Accepted.")));
        ansi_split.push_str(&format!("{}│\r\n", pad("")));
        ansi_split.push_str(&format!(
            "\x1b[1m›\x1b[0m \x1b[2mrun cargo test\x1b[0m{}│\x1b[1m›\x1b[0m \x1b[2mAsk a follow-up question\x1b[0m\r\n",
            " ".repeat(60 - 16)
        ));
        ansi_split.push_str(&format!("{}│\r\n", pad("")));
        ansi_split.push_str(&format!(
            "{}│  GPT-6.2-Sol low · ~/work\r\n",
            pad("  GPT-6.2-Sol low · ~/work")
        ));
        let split_read =
            read_composer_with(registry, Harness::Codex, &plain_split, Some(120), || {
                Ok::<_, ()>(sgr::parse(&ansi_split))
            })
            .unwrap();
        assert!(
            matches!(
                &split_read,
                ComposerRead::Text(t) | ComposerRead::Unsafe { text: t, .. }
                    if t == super::CODEX_SIDE_PLACEHOLDER
            ),
            "scrollback-prefixed split screen must resolve dim root autosuggest to side placeholder, got {split_read:?}"
        );
    }
}
