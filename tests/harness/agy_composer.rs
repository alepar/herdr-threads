//! agy composer policy over recorded `agent read --source detection` captures.
//! Included from `src/harness/agy/composer.rs`; the recipe is `tests/fixtures/agy/composer/README.md`.
use super::*;
use crate::{harness::registry::builtins, protocol::authority::Harness};

macro_rules! capture {
    ($name:literal) => {
        include_str!(concat!(
            "../fixtures/agy/composer/",
            $name,
            ".read-detection.txt"
        ))
    };
}

/// The captured pane was 119 columns wide (its rules are 119 `─`).
const WIDTH: Option<u16> = Some(119);

fn read(screen: &str) -> ComposerRead {
    AgyComposer.read(screen, WIDTH)
}

#[test]
fn text_captures_read_to_their_rows() {
    assert_eq!(read(capture!("empty")), ComposerRead::Empty);
    assert_eq!(
        read(capture!("draft")),
        ComposerRead::Text("hello draft".into())
    );
    assert_eq!(
        read(capture!("multiline")),
        ComposerRead::Text("first row\nsecond row".into())
    );
    // ctrl+u cleared the last row's text (an empty row remains), then joined it.
    for name in [
        capture!("multiline-after-ctrl-u-1"),
        capture!("multiline-after-ctrl-u-2"),
    ] {
        assert_eq!(read(name), ComposerRead::Text("first row".into()));
    }
}

#[test]
fn width_unknown_falls_back_to_the_rule() {
    assert_eq!(
        AgyComposer.read(capture!("draft"), None),
        ComposerRead::Text("hello draft".into())
    );
}

#[test]
fn busy_prompt_and_overlay_screens_are_unreadable_while_idle_subagent_screens_read_empty() {
    for (name, screen) in [
        ("busy", capture!("busy")),
        ("permission-prompt", capture!("permission-prompt")),
        ("help-overlay", capture!("help-overlay")),
    ] {
        assert_eq!(read(screen), ComposerRead::Unreadable, "{name}");
    }
    for (name, screen) in [
        ("subagent-generating", capture!("subagent-generating")),
        ("subagent-tool-running", capture!("subagent-tool-running")),
    ] {
        assert_eq!(read(screen), ComposerRead::Empty, "{name}");
        assert_eq!(AgyComposer.screen_blocked(screen), Some(false), "{name}");
        assert_eq!(
            AgyComposer.screen_turn_running(screen),
            Some(false),
            "{name}"
        );
    }
}

#[test]
fn an_agent_row_outside_the_live_region_does_not_count() {
    assert_eq!(read(capture!("old-agent-row")), ComposerRead::Empty);
}

#[test]
fn an_agent_row_without_its_bullet_is_recognized_as_status_region_and_unknown_rows_fail_closed() {
    let screen = capture!("subagent-generating").replace("● Agent(", "Agent(");
    assert!(screen.contains("  Agent(self: Probe Child)"));
    assert_eq!(read(&screen), ComposerRead::Empty);
    let unknown_region = capture!("subagent-generating").replace(
        "● Agent(self: Probe Child)  Working · 1s",
        "Unknown modal row inside box",
    );
    assert_eq!(read(&unknown_region), ComposerRead::Unreadable);
}

#[test]
fn typed_agent_text_is_a_draft() {
    let screen = capture!("draft").replace("hello draft", "Agent(x) helper");
    assert_eq!(read(&screen), ComposerRead::Text("Agent(x) helper".into()));
}

#[test]
fn unknown_screens_are_unreadable() {
    for screen in [
        "",
        "plain shell output\n$ ",
        "─────────────────────────\n> x\n─────────────────────────\n",
        // The idle footer is required.
        &capture!("empty").replace("? for shortcuts", "esc to cancel"),
        // More footer rows than a footer or statusline: an overlay below the box.
        &format!("{}one\ntwo\nthree\n", capture!("empty")),
        // The composer's first row must start with the prompt.
        &capture!("draft").replace("> hello draft", "hello draft"),
        // A continuation row must be indented two spaces.
        &capture!("multiline").replace("  second row", "second row"),
    ] {
        assert_eq!(read(screen), ComposerRead::Unreadable, "{screen:?}");
    }
}

/// A user-configured statusline replaces the default footer (ht-rot9).
const STATUSLINE: &str =
    "████░░░░░░░░░░░░░░░░ 18%/1m | Fake Model (Medium) | wk:100%/100% | default | !sbx";

/// `screen` with its last line (agy's default footer) replaced by the statusline.
fn with_statusline(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().collect();
    let (_, body) = lines.split_last().unwrap();
    format!("{}\n{STATUSLINE}\n", body.join("\n"))
}

#[test]
fn a_statusline_footer_reads_like_the_default_one() {
    assert_eq!(read(capture!("statusline-empty")), ComposerRead::Empty);
    assert_eq!(
        read(capture!("statusline-draft")),
        ComposerRead::Text("hello draft".into())
    );
    // The idle composer with agy's footer and the statusline stacked.
    let stacked = format!("{}{STATUSLINE}\n", capture!("empty"));
    assert_eq!(read(&stacked), ComposerRead::Empty);
}

// Catches a running turn read as an empty composer once the `esc to cancel` footer is gone.
#[test]
fn a_spinner_above_the_box_is_a_running_turn_whatever_the_footer() {
    let default_busy = with_statusline(capture!("busy"));
    assert!(!default_busy.contains("esc to cancel"));
    for (name, screen) in [
        ("statusline-busy", capture!("statusline-busy")),
        ("busy with a statusline", default_busy.as_str()),
    ] {
        assert_eq!(read(screen), ComposerRead::Unreadable, "{name}");
        assert_eq!(
            AgyComposer.screen_turn_running(screen),
            Some(true),
            "{name}"
        );
        assert_eq!(AgyComposer.screen_blocked(screen), None, "{name}");
    }
    let running_command =
        capture!("statusline-busy").replace("Generating...", "Running command...");
    assert_eq!(read(&running_command), ComposerRead::Unreadable);
    assert_eq!(
        AgyComposer.screen_turn_running(capture!("statusline-empty")),
        Some(false)
    );
    assert_eq!(
        AgyComposer.screen_blocked(capture!("statusline-empty")),
        Some(false)
    );
}

#[test]
fn overlay_and_prompt_stay_unreadable_while_idle_subagent_reads_empty_with_a_statusline() {
    assert_eq!(
        read(capture!("statusline-help-overlay")),
        ComposerRead::Unreadable
    );
    assert_eq!(
        read(&with_statusline(capture!("permission-prompt"))),
        ComposerRead::Unreadable
    );
    for (name, screen) in [
        ("subagent-generating", capture!("subagent-generating")),
        ("subagent-tool-running", capture!("subagent-tool-running")),
    ] {
        assert_eq!(
            read(&with_statusline(screen)),
            ComposerRead::Empty,
            "{name}"
        );
    }
}

#[test]
fn trailing_whitespace_in_a_row_is_unsafe() {
    let screen = capture!("draft").replace("hello draft", "hello draft  ");
    assert!(matches!(read(&screen), ComposerRead::Unsafe { .. }));
}

#[test]
fn registry_forwards_to_the_agy_policy() {
    let registry = builtins();
    let harness = Harness::Agent(registry.agent("agy").unwrap());
    assert_eq!(
        crate::harness::composer::read_composer(harness, capture!("draft"), WIDTH),
        ComposerRead::Text("hello draft".into())
    );
}

#[test]
fn capabilities_are_none_and_keys_come_from_the_captures() {
    assert_eq!(AgyComposer.capabilities(None), PokeCapabilities::NONE);
    assert_eq!(
        AgyComposer.capabilities(Some("1.3.2")),
        PokeCapabilities::NONE
    );
    assert_eq!(AgyComposer.clear_key(), "ctrl+u");
    assert_eq!(AgyComposer.restore_text("a\nb"), "a\nb");
}

#[test]
fn herdr_reports_the_agy_kind() {
    let list = include_str!("../fixtures/agy/composer/agent-list.txt");
    let list: serde_json::Value = serde_json::from_str(list).unwrap();
    let kind = list["result"]["agents"][0]["agent"].as_str().unwrap();
    assert!(crate::harness::agy::METADATA.host_kinds.contains(&kind));
    assert_eq!(kind, "agy");
}

// Catches a permission prompt read as typeable, or an idle composer read as blocked.
#[test]
fn screen_blocked_recognizes_the_permission_prompt_and_idle_composers() {
    let approval = include_str!("../fixtures/screen_blocked/agy/approval.txt");
    let idle = include_str!("../fixtures/screen_blocked/agy/idle.txt");
    assert_eq!(AgyComposer.screen_blocked(approval), Some(true));
    assert_eq!(AgyComposer.screen_blocked(idle), Some(false));
    assert_eq!(AgyComposer.screen_blocked(capture!("busy")), None);
    assert_eq!(AgyComposer.screen_blocked(capture!("draft")), Some(false));
}

// Catches a generating turn read as idle (a wake typed into it), an idle composer read as running
// (a stale busy never cleared), and a permission prompt read as either.
#[test]
fn screen_turn_running_recognizes_the_cancel_footer() {
    let running = include_str!("../fixtures/screen_turn_running/agy/running.txt");
    let idle = include_str!("../fixtures/screen_turn_running/agy/idle.txt");
    assert_eq!(AgyComposer.screen_turn_running(running), Some(true));
    assert_eq!(AgyComposer.screen_turn_running(idle), Some(false));
    assert_eq!(
        AgyComposer.screen_turn_running(capture!("permission-prompt")),
        None
    );
}

fn right_align(width: usize, left: &str, right: &str) -> String {
    let used = left.chars().count() + right.chars().count();
    let pad = width.saturating_sub(used).max(2);
    format!("{left}{}{right}", " ".repeat(pad))
}

#[test]
fn right_aligned_artifact_and_task_hints_read_as_empty_without_hiding_drafts() {
    let rule = "─".repeat(119);
    for hint in [
        "1 artifact · /artifact to review",
        "2 artifacts · /artifact to review",
        "1 artifact · /artifact",
        "3 task(s) · /tasks",
    ] {
        let prompt = right_align(119, "> ", hint);
        for footer in [
            "? for shortcuts                                                                                    Gemini 3.1 Pro · low",
            STATUSLINE,
        ] {
            let screen = format!("{rule}\n{prompt}\n{rule}\n{footer}\n");
            assert_eq!(read(&screen), ComposerRead::Empty, "{hint}");
            assert_eq!(AgyComposer.screen_blocked(&screen), Some(false), "{hint}");
            assert_eq!(
                AgyComposer.screen_turn_running(&screen),
                Some(false),
                "{hint}"
            );
        }
    }
    // Narrow pane where the right-aligned hint starts right after `> ` and fills to the rule.
    let hint = "1 artifact · /artifact to review";
    let narrow_width = 2 + hint.chars().count();
    let narrow_rule = "─".repeat(narrow_width);
    let narrow = format!("{narrow_rule}\n> {hint}\n{narrow_rule}\n{STATUSLINE}\n");
    assert_eq!(
        AgyComposer.read(&narrow, Some(narrow_width as u16)),
        ComposerRead::Empty
    );
    // A user draft on the left beside a right-aligned hint stays a draft, never empty.
    let draft_prompt = right_align(119, "> hello draft", "1 artifact · /artifact to review");
    let draft_screen = format!("{rule}\n{draft_prompt}\n{rule}\n{STATUSLINE}\n");
    assert_eq!(
        read(&draft_screen),
        ComposerRead::Text("hello draft".into())
    );
    // Text literally typed by the user at column 2 on a wide pane is NOT stripped.
    for typed in [
        "1 artifact · /artifact to review",
        "check 1 artifact · /artifact to review",
    ] {
        let typed_screen = format!("{rule}\n> {typed}\n{rule}\n{STATUSLINE}\n");
        assert_eq!(
            read(&typed_screen),
            ComposerRead::Text(typed.into()),
            "{typed}"
        );
    }
}

#[test]
fn mode_placeholders_read_as_empty_alone_and_with_artifact_hint() {
    let rule = "─".repeat(119);
    for placeholder in AGY_PLACEHOLDERS {
        let alone = format!("{rule}\n> {placeholder}\n{rule}\n{STATUSLINE}\n");
        assert_eq!(read(&alone), ComposerRead::Empty, "{placeholder}");
        let combined_prompt = right_align(
            119,
            &format!("> {placeholder}"),
            "1 artifact · /artifact to review",
        );
        let combined = format!("{rule}\n{combined_prompt}\n{rule}\n{STATUSLINE}\n");
        assert_eq!(read(&combined), ComposerRead::Empty, "{placeholder}");
    }
}

#[test]
fn background_timer_and_subagent_status_box_below_composer_reads_composer_and_keeps_busy_guards() {
    let rule = "─".repeat(119);
    let timer_box =
        format!("{rule}\n> \n{rule}\n  ● [18:21:05] 20m timer running\n{rule}\n{STATUSLINE}\n");
    assert_eq!(read(&timer_box), ComposerRead::Empty);
    assert_eq!(AgyComposer.screen_blocked(&timer_box), Some(false));
    assert_eq!(AgyComposer.screen_turn_running(&timer_box), Some(false));

    // Timer box + right-aligned /artifact hint + mode placeholder.
    let combo_prompt = right_align(
        119,
        "> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
        "1 artifact · /artifact to review",
    );
    let combo = format!(
        "{rule}\n{combo_prompt}\n{rule}\n  ● [16:33:37] 4h timer running\n{rule}\n{STATUSLINE}\n"
    );
    assert_eq!(read(&combo), ComposerRead::Empty);

    // User draft inside composer above a timer box stays Text.
    let timer_draft = format!(
        "{rule}\n> hello draft\n{rule}\n  ● [18:21:05] 20m timer running\n{rule}\n{STATUSLINE}\n"
    );
    assert_eq!(read(&timer_draft), ComposerRead::Text("hello draft".into()));

    // Running turn (spinner above composer or cancel footer) with a timer box stays Unreadable.
    let timer_busy_spinner = format!(
        "⣷  Generating...\n{rule}\n> \n{rule}\n  ● [18:21:05] 20m timer running\n{rule}\n{STATUSLINE}\n"
    );
    assert_eq!(read(&timer_busy_spinner), ComposerRead::Unreadable);
    assert_eq!(
        AgyComposer.screen_turn_running(&timer_busy_spinner),
        Some(true)
    );
    let timer_busy_footer =
        format!("{rule}\n> \n{rule}\n  ● [18:21:05] 20m timer running\n{rule}\nesc to cancel\n");
    assert_eq!(read(&timer_busy_footer), ComposerRead::Unreadable);
    assert_eq!(
        AgyComposer.screen_turn_running(&timer_busy_footer),
        Some(true)
    );

    // Mixed status box (background command + working subagent) peels cleanly so the idle parent
    // mode placeholder reads Empty (user decision A2, ht-ka7p).
    let mixed_subagent = format!(
        "{rule}\n> Auto mode: edits & safe commands auto-approved (shift+tab to cycle)\n{rule}\n  ● [18:38:30] /usr/bin/cmd running\n  ● Agent(self: wf-unit) · Claude Sonnet 5.5  Reading file · 6s\n{rule}\n{STATUSLINE}\n"
    );
    assert_eq!(read(&mixed_subagent), ComposerRead::Empty);

    // A multiline user draft whose continuation line mentions Agent(...) stays a draft.
    let multiline_agent = format!("{rule}\n> first\n  Agent(x) helper\n{rule}\n{STATUSLINE}\n");
    assert_eq!(
        read(&multiline_agent),
        ComposerRead::Text("first\nAgent(x) helper".into())
    );
}

#[test]
fn styled_autosuggest_placeholders_and_right_hints_distinguish_drafts() {
    use crate::harness::{composer::read_composer_with, registry::builtins, sgr};
    let registry = builtins();
    let agy_harness = Harness::Agent(registry.agent("agy").unwrap());
    let rule = format!("\x1b[38;5;8m{}\x1b[0m", "─".repeat(80));
    let plain_rule = "─".repeat(80);
    let prompt = "\x1b[38;5;12m>\x1b[0m ";
    let footer = "\x1b[38;5;8m? for shortcuts\x1b[0m";
    let read_ansi = |plain_body: &str, ansi_body: &str| {
        let plain = format!("{plain_rule}\n{plain_body}\n{plain_rule}\n? for shortcuts\n");
        let ansi = format!("{rule}\r\n{ansi_body}\r\n{rule}\r\n{footer}\r\n");
        let parsed = sgr::parse(&ansi).expect("valid ansi");
        read_composer_with(registry, agy_harness, &plain, None, || {
            Ok::<_, ()>(Some(parsed))
        })
        .unwrap()
    };

    // Uncaptured autosuggest/placeholder in 38;5;8, 38;5;7, 90, or dim -> Empty.
    for style in ["\x1b[38;5;8m", "\x1b[38;5;7m", "\x1b[90m", "\x1b[2m"] {
        assert_eq!(
            read_ansi(
                "> Try asking about recent changes",
                &format!("{prompt}{style}Try asking about recent changes\x1b[0m")
            ),
            ComposerRead::Empty,
            "{style:?}"
        );
    }

    // Typed plain user draft -> Text.
    assert_eq!(
        read_ansi("> hello draft", &format!("{prompt}hello draft")),
        ComposerRead::Text("hello draft".into())
    );

    // Typed plain draft on the left + clean right-aligned muted hint -> Text(left).
    let draft_right_plain = right_align(80, "> hello draft", "2 files · /review");
    let gap =
        " ".repeat(80 - "> hello draft".chars().count() - "2 files · /review".chars().count());
    let draft_right_ansi = format!("{prompt}hello draft{gap}\x1b[38;5;8m2 files · /review\x1b[0m");
    assert_eq!(
        read_ansi(&draft_right_plain, &draft_right_ansi),
        ComposerRead::Text("hello draft".into())
    );

    // Ambiguous/mixed inline style (plain + inline muted not right-aligned) -> Unsafe.
    assert!(matches!(
        read_ansi(
            "> hello suggestion",
            &format!("{prompt}hello \x1b[90msuggestion\x1b[0m")
        ),
        ComposerRead::Unsafe { .. }
    ));

    // Styled read with a 3-rule subagent status box below the composer (user decision A2,
    // ht-ka7p): muted autosuggest -> Empty, plain draft -> Text, busy spinner -> Unreadable.
    let subagent_plain_row = "  ● Agent(self: Probe Child) · Gemini 4 Neon  Generating · 5s";
    let subagent_ansi_row = format!("\x1b[38;5;8m{subagent_plain_row}\x1b[0m");
    let read_subagent_ansi = |prefix: &str, plain_body: &str, ansi_body: &str| {
        let plain = format!(
            "{prefix}{plain_rule}\n{plain_body}\n{plain_rule}\n{subagent_plain_row}\n{plain_rule}\n? for shortcuts\n"
        );
        let ansi = format!(
            "{prefix}{rule}\r\n{ansi_body}\r\n{rule}\r\n{subagent_ansi_row}\r\n{rule}\r\n{footer}\r\n"
        );
        let parsed = sgr::parse(&ansi).expect("valid ansi");
        read_composer_with(registry, agy_harness, &plain, None, || {
            Ok::<_, ()>(Some(parsed))
        })
        .unwrap()
    };
    assert_eq!(
        read_subagent_ansi(
            "",
            "> Try asking about recent changes",
            &format!("{prompt}\x1b[38;5;8mTry asking about recent changes\x1b[0m")
        ),
        ComposerRead::Empty
    );
    assert_eq!(
        read_subagent_ansi("", "> hello draft", &format!("{prompt}hello draft")),
        ComposerRead::Text("hello draft".into())
    );
    assert_eq!(
        read_subagent_ansi(
            "⣷  Generating...\n",
            "> hello draft",
            &format!("{prompt}hello draft")
        ),
        ComposerRead::Unreadable
    );
}

#[test]
fn wrapped_eighty_column_approval_dialog_stays_blocked() {
    let wrapped_approval = "\
────────────────────────────────────────────────────────────────────────────────
Run this command?
> 1. Yes, allow once
  2. Yes, and always allow in this conversation for commands that start with
     'herdr-threads --state-dir /home/example/workspace/state'
  3. Yes, and always allow for commands that start with
     'herdr-threads --state-dir /home/example/workspace/state' (Persist to
     settings.json)
  4. No, cancel

  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command
esc to cancel                                              Gemini 3.1 Pro · low
";
    assert_eq!(AgyComposer.screen_blocked(wrapped_approval), Some(true));
}

#[test]
fn captured_statusline_subagent_and_approval_screens_wake_idle_parent_and_refuse_negatives() {
    // Positive idle parent captures (ht-ka7p, user decision A2): empty composer above active
    // subagent status row + custom statusline, including beside an inline subagent approval card.
    for (name, screen) in [
        (
            "statusline-subagent-idle",
            capture!("statusline-subagent-idle"),
        ),
        (
            "statusline-subagent-approval",
            capture!("statusline-subagent-approval"),
        ),
    ] {
        assert_eq!(read(screen), ComposerRead::Empty, "{name}");
        assert_eq!(AgyComposer.screen_blocked(screen), Some(false), "{name}");
        assert_eq!(
            AgyComposer.screen_turn_running(screen),
            Some(false),
            "{name}"
        );
    }

    // Negative draft capture beside active subagent stays Text (never Empty).
    assert_eq!(
        read(capture!("statusline-subagent-draft")),
        ComposerRead::Text("hello draft".into())
    );
    assert_eq!(
        AgyComposer.screen_blocked(capture!("statusline-subagent-draft")),
        Some(false)
    );
    assert_eq!(
        AgyComposer.screen_turn_running(capture!("statusline-subagent-draft")),
        Some(false)
    );

    // Negative busy parent, help overlay, parent permission prompt, and alt+j subagent approval
    // picker all stay Unreadable.
    for (name, screen) in [
        (
            "statusline-subagent-parent-busy",
            capture!("statusline-subagent-parent-busy"),
        ),
        (
            "statusline-subagent-help-overlay",
            capture!("statusline-subagent-help-overlay"),
        ),
        (
            "statusline-subagent-approval-manage",
            capture!("statusline-subagent-approval-manage"),
        ),
        (
            "statusline-permission-prompt",
            capture!("statusline-permission-prompt"),
        ),
    ] {
        assert_eq!(read(screen), ComposerRead::Unreadable, "{name}");
    }

    // Busy and blocked recognizers on the captured statusline screens.
    assert_eq!(
        AgyComposer.screen_turn_running(capture!("statusline-subagent-parent-busy")),
        Some(true)
    );
    assert_eq!(
        AgyComposer.screen_blocked(capture!("statusline-subagent-parent-busy")),
        None
    );
    assert_eq!(
        AgyComposer.screen_blocked(capture!("statusline-permission-prompt")),
        Some(true)
    );
    assert_eq!(
        AgyComposer.screen_blocked(capture!("statusline-subagent-approval-manage")),
        Some(true)
    );
    assert_eq!(
        AgyComposer.screen_turn_running(capture!("statusline-subagent-approval-manage")),
        None
    );

    // Custom statusline footer text mentioning Agent(...) below the bottom rule reads Empty.
    let rule = "─".repeat(119);
    let footer_agent = format!("{rule}\n>\n{rule}\nAgent(monitor) | fake-model | !sbx\n");
    assert_eq!(read(&footer_agent), ComposerRead::Empty);
}
