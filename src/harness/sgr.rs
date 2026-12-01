//! A styled terminal screen: the text of a Herdr `agent read --format ansi`
//! split into plain lines and per-character SGR styles, so a composer reader
//! can tell dim placeholder or suggestion text from typed text.
//!
//! Only SGR (`ESC [ … m`) sequences are understood. Any other escape or
//! control character, or an SGR code not listed here, makes the screen
//! unparsable (`None`), and so does a screen without a single SGR sequence:
//! a reader that cannot be sure it sees the styles keeps the plain read.

/// An ANSI SGR foreground, background or underline colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// Standard (`30..=37` / `40..=47` => `0..=7`) or bright (`90..=97` / `100..=107` => `8..=15`)
    /// palette slot.
    Standard(u8),
    /// 256-colour indexed palette (`38;5;n` / `48;5;n` / `58;5;n`).
    Indexed(u8),
    /// 24-bit RGB colour (`38;2;r;g;b` / `48;2;r;g;b` / `58;2;r;g;b`).
    Rgb(u8, u8, u8),
}

impl Color {
    /// Muted gray palette or neutral mid-gray RGB colours used for placeholders,
    /// hints and autosuggest (never bright white or chromatic text).
    pub fn is_muted_gray(self) -> bool {
        match self {
            Self::Standard(7 | 8) => true,
            Self::Indexed(7 | 8 | 59 | 102 | 145 | 238..=250) => true,
            Self::Rgb(r, g, b) => {
                let min = r.min(g).min(b);
                let max = r.max(g).max(b);
                max - min <= 12 && (70..=190).contains(&r)
            }
            Self::Standard(_) | Self::Indexed(_) => false,
        }
    }
}

/// The attributes in effect for one character. `dim` is SGR 2; every other
/// attribute and any foreground, background or underline colour is tracked
/// separately so its own reset (22, 23, 39, ...) clears only it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    dim: bool,
    bold: bool,
    italic: bool,
    underline: bool,
    blink: bool,
    inverse: bool,
    hidden: bool,
    strike: bool,
    overline: bool,
    fg: Option<Color>,
    bg: Option<Color>,
    underline_colour: Option<Color>,
}

impl Style {
    /// No attribute and no colour: the terminal's default rendition.
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// Default rendition ignoring only background colour (e.g. typed text inside
    /// a composer with an active background colour).
    pub fn is_plain_ignoring_bg(&self) -> bool {
        Self { bg: None, ..*self } == Self::default()
    }

    /// SGR 2 and nothing else.
    pub fn is_dim_only(&self) -> bool {
        *self
            == Self {
                dim: true,
                ..Self::default()
            }
    }

    /// SGR 2 and nothing else besides an optional background colour.
    pub fn is_dim_ignoring_bg(&self) -> bool {
        Self { bg: None, ..*self }
            == Self {
                dim: true,
                ..Self::default()
            }
    }

    /// Foreground is a muted gray without emphasis/inversion/underline attributes.
    pub fn is_muted_fg(&self) -> bool {
        !self.bold
            && !self.underline
            && !self.blink
            && !self.inverse
            && !self.hidden
            && !self.strike
            && !self.overline
            && self.underline_colour.is_none()
            && self.fg.is_some_and(Color::is_muted_gray)
    }

    pub fn fg(&self) -> Option<Color> {
        self.fg
    }

    pub fn bg(&self) -> Option<Color> {
        self.bg
    }

    pub fn is_dim(&self) -> bool {
        self.dim
    }

    pub fn is_italic(&self) -> bool {
        self.italic
    }

    fn parse_colon_extended(fields: &[&str]) -> Option<Color> {
        match fields.get(1).copied()? {
            "5" if fields.len() == 3 => Some(Color::Indexed(fields[2].parse().ok()?)),
            "2" if fields.len() == 5 => Some(Color::Rgb(
                fields[2].parse().ok()?,
                fields[3].parse().ok()?,
                fields[4].parse().ok()?,
            )),
            "2" if fields.len() == 6 => Some(Color::Rgb(
                fields[3].parse().ok()?,
                fields[4].parse().ok()?,
                fields[5].parse().ok()?,
            )),
            _ => None,
        }
    }

    /// Applies one SGR parameter list; `None` on a code this reader does not know.
    fn apply(&mut self, params: &str) -> Option<()> {
        // `38:2:r:g:b` (colon sub-parameters) is one `;`-delimited item.
        let mut items = params.split(';');
        while let Some(item) = items.next() {
            if item.contains(':') {
                let fields: Vec<&str> = item.split(':').collect();
                let code = if fields[0].is_empty() {
                    0
                } else {
                    fields[0].parse::<u16>().ok()?
                };
                match code {
                    38 => self.fg = Some(Self::parse_colon_extended(&fields)?),
                    48 => self.bg = Some(Self::parse_colon_extended(&fields)?),
                    58 => self.underline_colour = Some(Self::parse_colon_extended(&fields)?),
                    _ => self.apply_simple(code)?,
                }
                continue;
            }
            let code = if item.is_empty() {
                0
            } else {
                item.parse::<u16>().ok()?
            };
            match code {
                extended @ (38 | 48 | 58) => {
                    let color = match items.next()?.parse::<u16>().ok()? {
                        5 => Color::Indexed(items.next()?.parse().ok()?),
                        2 => Color::Rgb(
                            items.next()?.parse().ok()?,
                            items.next()?.parse().ok()?,
                            items.next()?.parse().ok()?,
                        ),
                        _ => return None,
                    };
                    match extended {
                        38 => self.fg = Some(color),
                        48 => self.bg = Some(color),
                        _ => self.underline_colour = Some(color),
                    }
                }
                _ => self.apply_simple(code)?,
            }
        }
        Some(())
    }

    fn apply_simple(&mut self, code: u16) -> Option<()> {
        match code {
            0 => *self = Self::default(),
            1 => self.bold = true,
            2 => self.dim = true,
            3 => self.italic = true,
            4 | 21 => self.underline = true,
            5 | 6 => self.blink = true,
            7 => self.inverse = true,
            8 => self.hidden = true,
            9 => self.strike = true,
            22 => (self.bold, self.dim) = (false, false),
            23 => self.italic = false,
            24 => self.underline = false,
            25 => self.blink = false,
            27 => self.inverse = false,
            28 => self.hidden = false,
            29 => self.strike = false,
            30..=37 => self.fg = Some(Color::Standard((code - 30) as u8)),
            90..=97 => self.fg = Some(Color::Standard((code - 90 + 8) as u8)),
            39 => self.fg = None,
            40..=47 => self.bg = Some(Color::Standard((code - 40) as u8)),
            100..=107 => self.bg = Some(Color::Standard((code - 100 + 8) as u8)),
            49 => self.bg = None,
            53 => self.overline = true,
            55 => self.overline = false,
            59 => self.underline_colour = None,
            _ => return None,
        }
        Some(())
    }
}

/// One screen row: its text and the style of each of its characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledLine {
    pub text: String,
    pub styles: Vec<Style>,
}

/// Parses an ANSI screen. Lines end in `\n`, optionally preceded by `\r`
/// (Herdr's ANSI reads use `\r\n`); the style carries across lines as a
/// terminal's would.
pub fn parse(screen: &str) -> Option<Vec<StyledLine>> {
    let mut lines = Vec::new();
    let mut line = StyledLine {
        text: String::new(),
        styles: Vec::new(),
    };
    let mut style = Style::default();
    let mut saw_sgr = false;
    let mut chars = screen.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if chars.next()? != '[' {
                    return None;
                }
                let mut params = String::new();
                loop {
                    match chars.next()? {
                        'm' => break,
                        c @ ('0'..='9' | ';' | ':') => params.push(c),
                        _ => return None,
                    }
                }
                style.apply(&params)?;
                saw_sgr = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => lines.push(std::mem::replace(
                &mut line,
                StyledLine {
                    text: String::new(),
                    styles: Vec::new(),
                },
            )),
            c if c.is_control() => return None,
            c => {
                line.text.push(c);
                line.styles.push(style);
            }
        }
    }
    if !line.text.is_empty() {
        lines.push(line);
    }
    saw_sgr.then_some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles(screen: &str) -> Vec<(char, Style)> {
        parse(screen)
            .unwrap()
            .into_iter()
            .flat_map(|line| line.text.chars().zip(line.styles).collect::<Vec<_>>())
            .collect()
    }

    #[test]
    fn dim_plain_and_coloured_runs_are_told_apart() {
        let read = styles("❯\u{a0}\x1b[0m\x1b[2mrun\x1b[0m x \x1b[38;2;1;2;3my\x1b[39mz\r\n");
        let text: String = read.iter().map(|(c, _)| c).collect();
        assert_eq!(text, "❯\u{a0}run x yz");
        let is = |index: usize| read[index].1;
        assert!(is(0).is_plain() && is(1).is_plain());
        assert!((2..5).all(|index| is(index).is_dim_only()));
        assert!((5..8).all(|index| is(index).is_plain()));
        assert!(!is(8).is_plain() && !is(8).is_dim());
        assert!(is(9).is_plain());
    }

    #[test]
    fn resets_clear_only_their_own_attribute() {
        let read = styles("\x1b[1;2ma\x1b[22mb\x1b[2;48;5;4mc\x1b[49md\x1b[mE\n");
        assert!(!read[0].1.is_dim_only() && read[0].1.is_dim());
        assert!(read[1].1.is_plain());
        assert!(read[2].1.is_dim() && !read[2].1.is_dim_only());
        assert!(read[3].1.is_dim_only());
        assert!(read[4].1.is_plain());
        let colon = styles("\x1b[2;38:2::1:2:3mx\x1b[39my\n");
        assert!(!colon[0].1.is_dim_only() && colon[1].1.is_dim_only());
    }

    #[test]
    fn style_carries_across_lines_and_rows_keep_their_text() {
        let lines = parse("\x1b[2mone\r\ntwo\x1b[0m\r\nthree").unwrap();
        let texts: Vec<_> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three"]);
        assert!(lines[1].styles.iter().all(Style::is_dim_only));
        assert!(lines[2].styles.iter().all(Style::is_plain));
    }

    #[test]
    fn unknown_escapes_controls_and_unstyled_screens_are_unparsable() {
        for screen in [
            "plain text only\n",
            "\x1b[2mdim\x1b[0m \x1b[2Jcleared\n",
            "\x1b[2mdim\x1b]0;title\x07\n",
            "\x1b[2mdim\x1b[0m\tx\n",
            "\x1b[2mdim\x1b[0m\x1b[38;7mx\n",
            "\x1b[2mdim\x1b[0m\x1b[38;5mx\n",
            "\x1b[60mx\n",
            "\x1b[2",
        ] {
            assert_eq!(parse(screen), None, "{screen:?}");
        }
    }

    #[test]
    fn distinct_colors_and_predicates_work_across_representations() {
        let gray_vs_red = styles("\x1b[38;5;8ma\x1b[38;5;1mb\x1b[90mc\x1b[31md\n");
        assert_ne!(gray_vs_red[0].1, gray_vs_red[1].1);
        assert_ne!(gray_vs_red[2].1, gray_vs_red[3].1);
        assert_ne!(gray_vs_red[0].1, gray_vs_red[2].1);
        assert_eq!(gray_vs_red[0].1.fg(), Some(Color::Indexed(8)));
        assert_eq!(gray_vs_red[1].1.fg(), Some(Color::Indexed(1)));
        assert_eq!(gray_vs_red[2].1.fg(), Some(Color::Standard(8)));
        assert_eq!(gray_vs_red[3].1.fg(), Some(Color::Standard(1)));
        assert!(gray_vs_red[0].1.is_muted_fg());
        assert!(!gray_vs_red[1].1.is_muted_fg());
        assert!(gray_vs_red[2].1.is_muted_fg());
        assert!(!gray_vs_red[3].1.is_muted_fg());

        // Composer bg on dim autosuggest vs plain draft (Codex capture pattern).
        let codex = styles("\x1b[2m\x1b[48;2;55;54;52ma\x1b[0m\x1b[48;2;55;54;52mb\n");
        assert!(codex[0].1.is_dim_ignoring_bg());
        assert!(!codex[0].1.is_dim_only());
        assert!(!codex[0].1.is_plain_ignoring_bg());
        assert_eq!(codex[0].1.bg(), Some(Color::Rgb(55, 54, 52)));
        assert!(codex[1].1.is_plain_ignoring_bg());
        assert!(!codex[1].1.is_plain());
        assert!(!codex[1].1.is_dim_ignoring_bg());

        // Bold/chromatic fg never counts as muted gray, and bright white/blue don't either.
        let non_muted = styles(
            "\x1b[1;90ma\x1b[0m\x1b[38;5;12mb\x1b[97mc\x1b[38;2;255;255;255md\x1b[38:5:7me\x1b[38;2;128;128;128mf\n",
        );
        assert!(!non_muted[0].1.is_muted_fg());
        assert!(!non_muted[1].1.is_muted_fg());
        assert!(!non_muted[2].1.is_muted_fg());
        assert!(!non_muted[3].1.is_muted_fg());
        assert!(non_muted[4].1.is_muted_fg());
        assert!(non_muted[5].1.is_muted_fg());

        // Out-of-range channel/index values are rejected.
        assert_eq!(parse("\x1b[38;5;256mx\n"), None);
        assert_eq!(parse("\x1b[38;2;1;2;256mx\n"), None);
        assert_eq!(parse("\x1b[38:5:256mx\n"), None);
    }
}
