use super::*;
use crate::render::{self, Heading};
use crate::source::{self, tests::Scratch};
use crate::theme::Theme;

/// A document from standard input.
fn piped(text: &str) -> Document {
    Document {
        name: "standard input".to_string(),
        text: text.to_string(),
        path: None,
        stamp: None,
    }
}

fn file(name: &str, text: &str) -> Document {
    Document {
        name: name.to_string(),
        path: Some(name.into()),
        ..piped(text)
    }
}

/// Lines as they are, those starting with `#` being headings.
fn rendered(lines: Vec<String>) -> Rendered {
    let headings = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with('#'))
        .map(|(line, text)| {
            let level = text.len() - text.trim_start_matches('#').len();
            let text = text[level..].trim().to_string();
            Heading { line, level, text }
        })
        .collect();
    Rendered {
        lines,
        headings,
        code: Vec::new(),
    }
}

/// A pager whose layout is the text's own lines.
fn showing(height: u16, documents: Vec<Document>) -> Pager {
    Pager::new(80, height, documents, |text, _| {
        Ok(rendered(text.lines().map(str::to_owned).collect()))
    })
    .unwrap()
}

fn numbered(prefix: &str, count: usize) -> String {
    let lines: Vec<String> = (0..count).map(|n| format!("{prefix}{n}")).collect();
    lines.join("\n")
}

/// Ten lines in a five-row terminal: four rows of content and the status bar.
fn pager() -> Pager {
    showing(5, vec![piped(&numbered("line", 10))])
}

/// A pager over 600 columns of text, so that the number of lines depends on the width.
fn reflowing(width: u16) -> Pager {
    Pager::new(width, 5, vec![piped("")], |_, width| {
        Ok(rendered((0..600 / width).map(|n| format!("{n:->width$}")).collect()))
    })
    .unwrap()
}

fn press(pager: &mut Pager, code: KeyCode) -> ControlFlow<()> {
    pager.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl(pager: &mut Pager, c: char) -> ControlFlow<()> {
    pager.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn type_in(pager: &mut Pager, text: &str) {
    for c in text.chars() {
        assert!(press(pager, KeyCode::Char(c)).is_continue(), "{c} quit the pager");
    }
}

fn screen(pager: &Pager) -> String {
    let mut out = Vec::new();
    pager.draw(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn scrolling_stops_at_both_ends() {
    let mut p = pager();
    for (code, scroll) in [
        (KeyCode::Up, 0),
        (KeyCode::Down, 1),
        (KeyCode::Char('j'), 2),
        (KeyCode::Char('k'), 1),
        (KeyCode::PageDown, 5),
        (KeyCode::PageDown, 6),
        (KeyCode::Down, 6),
        (KeyCode::PageUp, 2),
        (KeyCode::End, 6),
        (KeyCode::Home, 0),
    ] {
        assert!(press(&mut p, code).is_continue());
        assert_eq!(p.scroll, scroll, "after {code:?}");
    }
}

#[test]
fn pages_half_pages_and_the_ends() {
    let mut p = showing(11, vec![piped(&numbered("line", 100))]);
    for (key, ctrled, scroll) in [
        (' ', false, 10),
        ('f', false, 20),
        ('f', true, 30),
        ('b', false, 20),
        ('b', true, 10),
        ('d', false, 15),
        ('d', true, 20),
        ('u', false, 15),
        ('u', true, 10),
        ('G', false, 90),
        ('d', false, 90),
        ('g', false, 0),
        ('u', false, 0),
    ] {
        let press = if ctrled {
            ctrl(&mut p, key)
        } else {
            press(&mut p, KeyCode::Char(key))
        };
        assert!(press.is_continue());
        assert_eq!(p.scroll, scroll, "after {key:?}, control {ctrled}");
    }
    // Other letters with control are not the plain ones.
    for key in ['j', 'g', 'q', 'n'] {
        let _ = ctrl(&mut p, key);
        assert_eq!((p.scroll, p.message.is_some()), (0, false), "{key}");
    }
}

#[test]
fn half_a_screen_of_one_row_still_moves() {
    let mut p = showing(2, vec![piped("a\nb\nc")]);
    let _ = press(&mut p, KeyCode::Char('d'));
    assert_eq!(p.scroll, 1);
}

#[test]
fn help_is_shown_scrolled_and_closed() {
    for open in [KeyCode::Char('h'), KeyCode::F(1)] {
        for close in [KeyCode::Char('q'), KeyCode::Char('h'), KeyCode::Esc, KeyCode::F(1)] {
            let mut p = pager();
            let _ = press(&mut p, KeyCode::Down);
            let _ = press(&mut p, open);
            assert!(screen(&p).contains("Keys") && screen(&p).contains("q or Esc to close"));
            assert!(press(&mut p, KeyCode::Char('x')).is_continue());
            assert!(press(&mut p, close).is_continue(), "{close:?} quit the pager");
            assert!(screen(&p).contains("line1") && !screen(&p).contains("Keys"));
            assert_eq!(p.scroll, 1);
        }
    }
    let mut p = pager();
    let _ = press(&mut p, KeyCode::Char('h'));
    assert!(!screen(&p).contains("quit"));
    let _ = press(&mut p, KeyCode::Char('G'));
    assert!(screen(&p).contains("quit") && !screen(&p).contains("Keys"));
    assert_eq!(p.scroll, 0, "the document moved");
    assert!(ctrl(&mut p, 'c').is_break());
}

#[test]
fn the_wheel_scrolls_what_is_on_screen() {
    let mut p = pager();
    p.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(p.scroll, 3);
    p.handle_mouse(MouseEventKind::ScrollDown);
    p.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(p.scroll, 6);
    assert!(p.handle_mouse(MouseEventKind::ScrollUp));
    assert!(!p.handle_mouse(MouseEventKind::Moved));
    assert_eq!(p.scroll, 3);
    let _ = press(&mut p, KeyCode::Char('h'));
    p.handle_mouse(MouseEventKind::ScrollDown);
    assert!(!screen(&p).contains("Keys"));
    assert_eq!(p.scroll, 3);
}

#[test]
fn scrolling_up_after_the_terminal_grew_lands_inside_the_document() {
    let mut p = pager();
    let _ = press(&mut p, KeyCode::End);
    p.term_height = 9;
    let _ = press(&mut p, KeyCode::Up);
    assert_eq!(p.scroll, 2);
}

#[test]
fn q_and_ctrl_c_quit() {
    assert!(press(&mut pager(), KeyCode::Char('q')).is_break());
    assert!(ctrl(&mut pager(), 'c').is_break());
    let mut p = pager();
    type_in(&mut p, ";");
    assert!(ctrl(&mut p, 'c').is_break());
}

#[test]
fn command_mode_runs_q_and_quit_only() {
    for (command, quits) in [("q", true), ("quit", true), (" q ", true), ("x", false), ("", false)] {
        let mut p = pager();
        type_in(&mut p, ";");
        type_in(&mut p, command);
        assert_eq!(press(&mut p, KeyCode::Enter).is_break(), quits, "{command:?}");
    }
}

#[test]
fn command_mode_can_be_edited_and_cancelled() {
    let mut p = pager();
    type_in(&mut p, ";qjk");
    assert!(screen(&p).contains(":qjk"));
    let _ = press(&mut p, KeyCode::Backspace);
    let _ = ctrl(&mut p, 'h');
    assert!(screen(&p).contains(":q\x1b"));
    let _ = press(&mut p, KeyCode::Esc);
    assert!(screen(&p).contains("h for help"));
    assert_eq!(p.scroll, 0);
    type_in(&mut p, ";");
    assert!(ctrl(&mut p, 'j').is_continue(), "an empty command does nothing");
}

#[test]
fn esc_outside_command_mode_does_nothing() {
    let mut p = pager();
    assert!(press(&mut p, KeyCode::Esc).is_continue());
    assert_eq!(p.scroll, 0);
}

#[test]
fn the_screen_shows_the_visible_lines_and_position() {
    let mut p = pager();
    let first = screen(&p);
    assert!(first.contains("line3") && !first.contains("line4"), "{first:?}");
    assert!(first.contains(" mdview  4/10  40%"), "{first:?}");
    let _ = press(&mut p, KeyCode::End);
    let last = screen(&p);
    assert!(last.contains("line9") && !last.contains("line5"), "{last:?}");
    assert!(last.contains(" mdview  10/10  100%"), "{last:?}");
}

#[test]
fn an_empty_document_is_at_one_hundred_percent() {
    let empty = showing(5, vec![piped("")]);
    assert!(screen(&empty).contains("0/0  100%"));
}

#[test]
fn a_new_width_lays_the_document_out_again_at_the_same_place() {
    let mut p = reflowing(20);
    for _ in 0..15 {
        let _ = press(&mut p, KeyCode::Down);
    }
    p.resize(10, 5).unwrap();
    assert_eq!((p.view.lines.len(), p.scroll), (60, 30));
    p.resize(30, 5).unwrap();
    assert_eq!((p.view.lines.len(), p.scroll), (20, 10));
    let _ = press(&mut p, KeyCode::Home);
    p.resize(20, 5).unwrap();
    assert_eq!((p.view.lines.len(), p.scroll), (30, 0));
}

#[test]
fn a_resize_at_the_end_stays_at_the_end() {
    let mut p = reflowing(20);
    let _ = press(&mut p, KeyCode::End);
    p.resize(10, 5).unwrap();
    assert_eq!(p.scroll, 56);
    p.resize(30, 9).unwrap();
    assert_eq!(p.scroll, 12);
}

#[test]
fn a_change_of_height_alone_or_an_unknown_width_keeps_the_layout() {
    let mut p = reflowing(20);
    p.resize(0, 9).unwrap();
    p.resize(20, 9).unwrap();
    assert_eq!((p.term_width, p.term_height, p.view.lines.len()), (20, 9, 30));
}

#[test]
fn lines_wider_than_the_terminal_are_cut_with_a_marker() {
    let mut p = showing(3, vec![piped("0123456789")]);
    p.term_width = 8;
    let shown = screen(&p);
    assert!(shown.contains("0123456\x1b[0m\x1b[7m›"), "{shown:?}");
    assert!(!shown.contains("01234567"), "{shown:?}");
    // The status bar too.
    assert!(shown.contains(" mdview\x1b[0m\x1b[7m›"), "{shown:?}");
}

/// Twenty lines, with headings on lines 2, 8 and 18.
fn sections() -> Pager {
    let mut lines: Vec<String> = (0..20).map(|n| format!("line{n}")).collect();
    lines[2] = "# One".to_string();
    lines[8] = "## Two".to_string();
    lines[18] = "### Three".to_string();
    showing(5, vec![piped(&lines.join("\n"))])
}

#[test]
fn brackets_jump_between_headings() {
    let mut p = sections();
    assert!(!screen(&p).contains('§'));
    // The last heading can only come as near the top as the end of the document allows.
    for (key, scroll, section) in [(']', 2, "One"), (']', 8, "Two"), (']', 16, "Two")] {
        let _ = press(&mut p, KeyCode::Char(key));
        assert_eq!(p.scroll, scroll);
        assert!(screen(&p).contains(&format!("§ {section}")), "{:?}", screen(&p));
    }
    let _ = press(&mut p, KeyCode::Char(']'));
    assert!(screen(&p).contains("no next heading"));
    for scroll in [8, 2] {
        let _ = press(&mut p, KeyCode::Char('['));
        assert_eq!(p.scroll, scroll);
    }
    let _ = press(&mut p, KeyCode::Char('['));
    assert!(screen(&p).contains("no previous heading"));
    assert_eq!(p.scroll, 2);
}

#[test]
fn the_contents_are_listed_by_level_and_jumped_from() {
    let mut p = sections();
    let _ = press(&mut p, KeyCode::Char('t'));
    let shown = screen(&p);
    assert!(
        shown.contains("Contents") && shown.contains("\x1b[7m> One\x1b[0m"),
        "{shown:?}"
    );
    let _ = press(&mut p, KeyCode::Char('j'));
    let shown = screen(&p);
    assert!(shown.contains("\x1b[7m>   Two\x1b[0m"), "{shown:?}");
    // The list scrolls to keep the chosen one in sight.
    let _ = press(&mut p, KeyCode::Down);
    let _ = press(&mut p, KeyCode::Down);
    let shown = screen(&p);
    assert!(
        shown.contains(">     Three") && !shown.contains("Contents"),
        "{shown:?}"
    );
    let _ = press(&mut p, KeyCode::Char('k'));
    assert!(press(&mut p, KeyCode::Enter).is_continue());
    assert_eq!(p.scroll, 8);
    assert!(screen(&p).contains("## Two"));
    // It opens on the section being read.
    type_in(&mut p, ":toc");
    let _ = press(&mut p, KeyCode::Enter);
    assert!(screen(&p).contains(">   Two"));
    let _ = press(&mut p, KeyCode::Char('g'));
    for close in [KeyCode::Char('q'), KeyCode::Esc, KeyCode::Char('t')] {
        assert!(press(&mut p, close).is_continue(), "{close:?} quit the pager");
        assert_eq!(p.scroll, 8, "{close:?}");
        assert!(screen(&p).contains("## Two") && !screen(&p).contains("Contents"));
        let _ = press(&mut p, KeyCode::Char('t'));
    }
}

#[test]
fn a_document_without_headings_has_no_contents() {
    let mut p = pager();
    for key in ['t', ']', '['] {
        let _ = press(&mut p, KeyCode::Char(key));
        assert!(screen(&p).contains(" no "), "{key}: {:?}", screen(&p));
        assert_eq!(p.scroll, 0);
    }
    assert!(press(&mut p, KeyCode::Char('q')).is_break());
}

/// Forty lines with `needle` on lines 5, 20 and 22, the last in capitals.
fn haystack() -> Pager {
    let mut lines: Vec<String> = (0..40).map(|n| format!("line{n}")).collect();
    lines[5] = "a needle".to_string();
    lines[20] = "needle, needle".to_string();
    lines[22] = "NEEDLE".to_string();
    showing(11, vec![piped(&lines.join("\n"))])
}

fn search(p: &mut Pager, typed: &str) {
    type_in(p, typed);
    assert!(press(p, KeyCode::Enter).is_continue());
}

/// Presses each key and checks the match it lands on: the line, and the top of the screen.
fn lands(p: &mut Pager, steps: &[(char, usize, usize)]) {
    for &(key, line, scroll) in steps {
        let _ = press(p, KeyCode::Char(key));
        let current = p.search.as_ref().and_then(|s| s.current);
        assert_eq!((current, p.scroll), (Some(line), scroll), "after {key}");
    }
}

#[test]
fn a_search_jumps_near_the_top_and_n_goes_round_the_matches() {
    let mut p = haystack();
    search(&mut p, "/needle");
    assert_eq!(p.scroll, 2);
    assert!(screen(&p).contains("a \x1b[7mneedle\x1b[27m"), "{:?}", screen(&p));
    assert!(screen(&p).contains("/needle  line 1 of 3"), "{:?}", screen(&p));
    lands(&mut p, &[('n', 20, 17), ('n', 22, 19), ('n', 5, 2)]);
    assert!(screen(&p).contains("wrapped to the top"));
    lands(&mut p, &[('N', 22, 19)]);
    assert!(screen(&p).contains("wrapped to the bottom"));
    lands(&mut p, &[('N', 20, 17), ('N', 5, 2)]);
    assert!(!screen(&p).contains("wrapped"));
}

#[test]
fn a_search_backward_starts_from_the_bottom_of_the_screen() {
    let mut p = haystack();
    let _ = press(&mut p, KeyCode::End);
    search(&mut p, "?needle");
    assert_eq!(p.scroll, 19);
    assert!(screen(&p).contains("?needle  line 3 of 3"), "{:?}", screen(&p));
    lands(&mut p, &[('n', 20, 17), ('n', 5, 2), ('N', 20, 17)]);
}

#[test]
fn once_scrolled_away_n_goes_on_from_the_screen() {
    let mut p = haystack();
    search(&mut p, "/needle");
    let _ = press(&mut p, KeyCode::Char('G'));
    lands(&mut p, &[('N', 22, 19)]);
    let _ = press(&mut p, KeyCode::Char('g'));
    lands(&mut p, &[('n', 5, 2)]);
}

#[test]
fn a_capital_in_the_pattern_makes_case_count() {
    let mut p = haystack();
    search(&mut p, "/NEEDLE");
    assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [22]);
    search(&mut p, "/needle");
    assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [5, 20, 22]);
    assert_eq!(p.matches[&20].len(), 2);
}

#[test]
fn what_is_not_there_is_said_not_to_be() {
    let mut p = haystack();
    let _ = press(&mut p, KeyCode::Down);
    search(&mut p, "/haystack");
    assert!(screen(&p).contains("pattern not found: haystack"));
    assert_eq!(p.scroll, 1);
    let _ = press(&mut p, KeyCode::Char('n'));
    assert!(screen(&p).contains("pattern not found"));
    let mut p = haystack();
    for key in ['n', 'N'] {
        let _ = press(&mut p, KeyCode::Char(key));
        assert!(screen(&p).contains("no previous search"));
    }
    search(&mut p, "/");
    assert!(p.search.is_none());
}

#[test]
fn the_pattern_can_be_edited_cancelled_and_cleared() {
    let mut p = haystack();
    type_in(&mut p, "/qx");
    assert!(screen(&p).contains("/qx\x1b"));
    let _ = press(&mut p, KeyCode::Backspace);
    assert!(screen(&p).contains("/q\x1b"));
    let _ = press(&mut p, KeyCode::Esc);
    assert!(p.search.is_none() && screen(&p).contains("h for help"));
    search(&mut p, "/needle");
    // An empty pattern is the last one again.
    search(&mut p, "/");
    assert_eq!(p.search.as_ref().and_then(|s| s.current), Some(20));
    let _ = press(&mut p, KeyCode::Esc);
    assert!(!screen(&p).contains("\x1b[7mneedle"));
    assert!(p.search.is_none() && p.matches.is_empty());
}

#[test]
fn matches_are_found_again_after_a_resize_and_the_current_one_stays_put() {
    let words: Vec<String> = (0..60).map(|n| format!("word{n}")).collect();
    let text = format!("{} **Need** 漢字 {}", words.join(" "), words.join(" "));
    let options = render::Options {
        color: true,
        links: false,
        theme: Theme::Dark,
        width: 40,
    };
    let layout = move |text: &str, width| render::render_lines(text, &render::Options { width, ..options });
    let mut p = Pager::new(40, 6, vec![piped(&text)], layout).unwrap();
    search(&mut p, "/漢字");
    let row_of = |p: &Pager| {
        let line = p.search.as_ref().and_then(|s| s.current).unwrap();
        assert!(wrap::plain(&p.view.lines[line]).contains("漢字"));
        line - p.scroll
    };
    let row = row_of(&p);
    for width in [20, 75, 33] {
        p.resize(width, 6).unwrap();
        assert_eq!(p.matches.len(), 1, "{width}");
        assert_eq!(row_of(&p), row, "{width}");
        assert!(screen(&p).contains("\x1b[7m漢字\x1b[27m"), "{width}: {:?}", screen(&p));
    }
}

#[test]
fn a_search_carries_over_to_the_next_file() {
    let mut p = showing(5, vec![file("a.md", "x\nneedle"), file("b.md", "needle\ny")]);
    search(&mut p, "/needle");
    search(&mut p, ":n");
    assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [0]);
    assert!(screen(&p).contains("\x1b[7mneedle"));
}

/// A pager over the real renderer, without colour.
fn markdown(width: u16, height: u16, text: &str) -> Pager {
    let options = render::Options {
        color: false,
        links: false,
        theme: Theme::Dark,
        width: usize::from(width),
    };
    let layout = move |text: &str, width| render::render_lines(text, &render::Options { width, ..options });
    Pager::new(width, height, vec![piped(text)], layout).unwrap()
}

const LONG_CODE: &str = "prose\n\n```\nshort\n0123456789abcdefghijklmnopqrstuvwxyz needle\n```\n";

#[test]
fn code_scrolls_sideways_and_nothing_else_does() {
    let mut p = markdown(20, 10, LONG_CODE);
    assert!(
        screen(&p).contains("  0123456789abcdefg\x1b[0m\x1b[7m›"),
        "{:?}",
        screen(&p)
    );
    let _ = press(&mut p, KeyCode::Right);
    let shown = screen(&p);
    assert!(shown.contains("  \x1b[0m\x1b[7m‹\x1b[0m9abcdefghijklmno"), "{shown:?}");
    assert!(shown.contains("prose"), "{shown:?}");
    assert!(p.status().contains("code +8"), "{}", p.status());
    // No further than the end of the longest line, which is then in view.
    for _ in 0..9 {
        let _ = press(&mut p, KeyCode::Char('>'));
    }
    assert_eq!(p.shift, 25);
    assert!(screen(&p).contains("xyz needle\x1b["), "{:?}", screen(&p));
    let _ = press(&mut p, KeyCode::Char('<'));
    assert_eq!(p.shift, 17);
    p.handle_mouse(MouseEventKind::ScrollLeft);
    p.handle_mouse(MouseEventKind::ScrollLeft);
    let _ = press(&mut p, KeyCode::Left);
    assert_eq!(p.shift, 0);
    p.handle_mouse(MouseEventKind::ScrollRight);
    assert_eq!(p.shift, 8);
    // A wider screen needs less of it.
    p.resize(42, 10).unwrap();
    assert_eq!(p.shift, 3);
}

#[test]
fn nothing_scrolls_sideways_without_long_code() {
    let mut p = markdown(20, 10, "some words that are long enough to wrap\n\n```\nshort\n```\n");
    let _ = press(&mut p, KeyCode::Right);
    assert_eq!(p.shift, 0);
}

#[test]
fn a_match_off_the_side_of_the_screen_is_brought_into_view() {
    let mut p = markdown(20, 10, LONG_CODE);
    search(&mut p, "/needle");
    assert!(screen(&p).contains("\x1b[7mneedle\x1b[27m"), "{:?}", screen(&p));
    search(&mut p, "/0123");
    assert_eq!(p.shift, 0);
    assert!(screen(&p).contains("\x1b[7m0123\x1b[27m"), "{:?}", screen(&p));
}

/// A pager following a file that starts with `text`.
fn following(text: &str) -> (Scratch, Pager) {
    let dir = Scratch::new();
    std::fs::write(dir.path("a.md"), text).unwrap();
    let document = source::load(dir.path("a.md").as_os_str()).unwrap();
    (dir, showing(5, vec![document]).with_follow(true))
}

#[test]
fn a_followed_file_is_shown_again_when_it_changes() {
    let (dir, mut p) = following(&numbered("line", 10));
    assert!(!p.check_file(), "nothing has happened");
    assert!(p.status().contains("following  4/10"), "{}", p.status());

    // Away from the end, the view stays where it is.
    let _ = press(&mut p, KeyCode::Down);
    std::fs::write(dir.path("a.md"), numbered("line", 20)).unwrap();
    assert!(p.check_file());
    assert_eq!((p.scroll, p.view.lines.len()), (1, 20));

    // At the end, it stays at the end.
    let _ = press(&mut p, KeyCode::End);
    std::fs::write(dir.path("a.md"), numbered("line", 30)).unwrap();
    assert!(p.check_file());
    assert_eq!(p.scroll, 26);
    assert!(screen(&p).contains("line29"));

    // A file that shrinks is not scrolled past.
    std::fs::write(dir.path("a.md"), "short").unwrap();
    assert!(p.check_file());
    assert_eq!(p.scroll, 0);
    assert!(screen(&p).contains("short"));
}

#[test]
fn a_followed_file_that_goes_away_is_waited_for() {
    let (dir, mut p) = following("here");
    std::fs::remove_file(dir.path("a.md")).unwrap();
    assert!(p.check_file());
    assert!(!p.check_file(), "said once");
    assert!(
        screen(&p).contains("here") && p.status().contains("still watching"),
        "{}",
        p.status()
    );
    std::fs::write(dir.path("a.md"), "back").unwrap();
    assert!(p.check_file());
    assert!(screen(&p).contains("back") && !p.status().contains("watching"));
}

#[test]
fn a_change_keeps_the_search_and_mends_the_contents() {
    let (dir, mut p) = following("# A\nx\n# B\nneedle");
    search(&mut p, "/needle");
    let _ = press(&mut p, KeyCode::Char('t'));
    let _ = press(&mut p, KeyCode::End);
    std::fs::write(dir.path("a.md"), "needle\n# A\nand more text").unwrap();
    assert!(p.check_file());
    assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [0]);
    assert!(screen(&p).contains("> A"), "{:?}", screen(&p));
    std::fs::write(dir.path("a.md"), "no headings").unwrap();
    assert!(p.check_file());
    assert!(screen(&p).contains("no headings") && !screen(&p).contains("Contents"));
}

#[test]
fn files_are_not_watched_unless_asked() {
    let (dir, mut p) = following("old");
    p.follow = false;
    std::fs::write(dir.path("a.md"), "newer").unwrap();
    assert!(!p.check_file());
    assert!(screen(&p).contains("old"));
}

#[test]
fn a_long_path_is_cut_at_the_front_to_leave_room_for_the_rest() {
    let name = format!("/{}/notes.md", "deep/".repeat(20));
    let p = showing(5, vec![file(&name, "x")]);
    let status = p.status();
    assert!(
        status.contains("…") && status.contains("/notes.md  1/1  100%"),
        "{status}"
    );
    assert!(
        visible_width(&p.file_label()) <= usize::from(p.term_width / 2).max(16) + 2,
        "{status}"
    );
    assert_eq!(p.short_name("short.md"), "short.md");
}

#[test]
fn every_line_of_the_key_list_is_indented_alike() {
    for line in KEYS.lines() {
        assert!(line.starts_with("  ") && !line.starts_with("   "), "{line:?}");
    }
}

#[test]
fn a_document_fits_if_it_leaves_a_row_of_the_screen_free() {
    let lines = |n: usize| vec!["x".to_string(); n];
    assert!(fits_screen(&lines(0), 80, 5));
    assert!(fits_screen(&lines(4), 80, 5));
    assert!(!fits_screen(&lines(5), 80, 5));
    // Blank lines take a row, and long ones several.
    assert!(fits_screen(&[String::new(), "x".repeat(20)], 10, 4));
    assert!(!fits_screen(&[String::new(), "x".repeat(21)], 10, 4));
    // Styling takes no room.
    assert!(fits_screen(&[format!("\x1b[1m{}\x1b[0m", "x".repeat(10))], 10, 2));
}

#[test]
fn n_and_p_move_between_files_and_keep_each_place() {
    let mut p = showing(
        5,
        vec![file("a.md", &numbered("a", 10)), file("b.md", &numbered("b", 10))],
    );
    let command = |p: &mut Pager, command: &str| {
        type_in(p, ":");
        type_in(p, command);
        assert!(press(p, KeyCode::Enter).is_continue());
    };
    assert!(screen(&p).contains(" mdview  a.md (1/2)  4/10"), "{:?}", screen(&p));
    let _ = press(&mut p, KeyCode::Down);
    command(&mut p, "n");
    assert!(screen(&p).contains("b.md (2/2)  4/10"), "{:?}", screen(&p));
    assert!(screen(&p).contains("b0") && !screen(&p).contains("a1"));
    let _ = press(&mut p, KeyCode::End);
    command(&mut p, "p");
    assert_eq!((p.current, p.scroll), (0, 1));
    command(&mut p, "n");
    assert_eq!((p.current, p.scroll), (1, 6));
}

#[test]
fn there_is_nothing_before_the_first_file_or_after_the_last() {
    let mut p = showing(5, vec![file("a.md", "a"), file("b.md", "b")]);
    type_in(&mut p, ":p");
    let _ = press(&mut p, KeyCode::Enter);
    assert!(screen(&p).contains("no previous file"));
    // The message lasts until the next key.
    let _ = press(&mut p, KeyCode::Down);
    assert!(screen(&p).contains("a.md (1/2)"));
    for _ in 0..2 {
        type_in(&mut p, ":n");
        let _ = press(&mut p, KeyCode::Enter);
    }
    assert!(screen(&p).contains("no next file"));
    assert_eq!(p.current, 1);
}

#[test]
fn a_single_file_is_named_and_standard_input_is_not() {
    assert!(screen(&showing(5, vec![file("a.md", "x")])).contains(" mdview  a.md  1/1"));
    assert!(screen(&showing(5, vec![piped("x")])).contains(" mdview  1/1"));
}

#[test]
fn an_unknown_command_and_a_notice_show_in_the_status_bar() {
    let mut p = pager();
    p.notify("b.md: No such file".to_string());
    assert!(screen(&p).contains("b.md: No such file"));
    type_in(&mut p, ":wq");
    assert!(press(&mut p, KeyCode::Enter).is_continue());
    assert!(screen(&p).contains("unknown command: wq"));
}

/// A terminal reports pasted C1 characters as keys, and what is typed is shown back to it.
#[test]
fn control_characters_are_neither_taken_as_typed_nor_echoed() {
    let mut p = pager();
    type_in(&mut p, "/a\u{9b}2J\u{7f}\u{1b}b");
    assert_eq!(p.input, "a2Jb");
    assert!(screen(&p).contains("/a2Jb"));

    // However one got there, it is spelled out.
    p.input = "a\x1b]0;PWN\x07\u{9b}".to_string();
    assert!(screen(&p).contains("/a^[]0;PWN^G<9B>\x1b["), "{:?}", screen(&p));
    assert!(press(&mut p, KeyCode::Enter).is_continue());
    assert!(
        screen(&p).contains("pattern not found: a^[]0;PWN^G<9B>\x1b["),
        "{:?}",
        screen(&p)
    );

    type_in(&mut p, ":");
    p.input = "w\x1b[2J".to_string();
    assert!(press(&mut p, KeyCode::Enter).is_continue());
    assert!(screen(&p).contains("unknown command: w^[[2J\x1b["), "{:?}", screen(&p));

    let mut p = showing(5, vec![piped("one\na\x07b\n")]);
    type_in(&mut p, "/");
    p.input = "a\x07b".to_string();
    assert!(press(&mut p, KeyCode::Enter).is_continue());
    assert!(screen(&p).contains("/a^Gb  line 1 of 1"), "{:?}", screen(&p));
}

/// Runs the event loop on the given events, and after them on none until it stops.
fn run_on(pager: &mut Pager, received: &Received, events: Vec<TermEvent>, then: impl Fn(&Received)) -> Pause {
    let mut events = events.into_iter();
    let mut waits = 0;
    let next = |_| {
        let event = events.next();
        if event.is_none() {
            waits += 1;
            assert!(waits < 10, "the loop did not stop");
            then(received);
        }
        Ok(event)
    };
    pager.event_loop(&mut Vec::new(), received, next).unwrap()
}

#[test]
fn a_signal_noted_while_waiting_ends_the_event_loop() {
    let received = Received::default();
    assert_eq!(run_on(&mut pager(), &received, Vec::new(), |r| r.note(15)), Pause::Quit);
    assert_eq!(received.ending(), Some(15));
}

#[test]
fn a_signal_comes_before_keys_still_waiting() {
    let received = Received::default();
    received.note(1);
    let mut p = pager();
    let down = TermEvent::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(run_on(&mut p, &received, vec![down], |_| {}), Pause::Quit);
    assert_eq!(p.scroll, 0);
}

#[test]
fn ctrl_z_suspends_in_any_mode_and_continuing_is_noticed() {
    let mut p = pager();
    let slash = TermEvent::Key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    let ctrl_z = TermEvent::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
    let received = Received::default();
    assert_eq!(run_on(&mut p, &received, vec![slash, ctrl_z], |_| {}), Pause::Suspend);
    assert!(matches!(p.mode, Mode::Typing(_)), "what was being typed is kept");
    assert_eq!(
        run_on(&mut p, &received, Vec::new(), |r| r.note(signal_hook::consts::SIGCONT)),
        Pause::Continued
    );
}
