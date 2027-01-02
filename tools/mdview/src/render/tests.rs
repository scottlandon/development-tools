use super::*;
use crate::wrap::visible_width;

const WIDTH: usize = 40;
/// For the wrapping tests.
const NARROW: usize = 20;

fn options(width: usize) -> Options {
    Options {
        color: true,
        links: false,
        theme: Theme::Dark,
        width,
    }
}

fn linked(markdown: &str, width: usize) -> String {
    rendered(
        markdown,
        &Options {
            links: true,
            ..options(width)
        },
    )
}

fn rendered(markdown: &str, options: &Options) -> String {
    let mut out = Vec::new();
    render(markdown, options, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// The rendered bytes, styling included.
fn ansi_at(markdown: &str, width: usize) -> String {
    rendered(markdown, &options(width))
}

fn ansi(markdown: &str) -> String {
    ansi_at(markdown, WIDTH)
}

/// `styled` with every `ESC [ … m` and hyperlink removed.
fn strip(styled: &str) -> String {
    let mut unlinked = String::new();
    let mut rest = styled;
    while let Some((before, link)) = rest.split_once("\x1b]8;") {
        unlinked.push_str(before);
        rest = link.split_once("\x1b\\").map_or("", |(_, after)| after);
    }
    unlinked.push_str(rest);

    let mut parts = unlinked.split("\x1b[");
    let mut text = parts.next().unwrap_or_default().to_string();
    for part in parts {
        text.push_str(part.split_once('m').map_or(part, |(_, rest)| rest));
    }
    text
}

fn plain(markdown: &str) -> String {
    strip(&ansi(markdown))
}

/// The non-empty lines of a narrow rendering, styling removed.
fn narrow(markdown: &str) -> Vec<String> {
    strip(&ansi_at(markdown, NARROW))
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Non-empty lines of [`plain`].
fn lines(markdown: &str) -> Vec<String> {
    plain(markdown)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Distinct 24-bit foreground colours, which only the syntax highlighter emits.
fn highlight_colours(styled: &str) -> std::collections::BTreeSet<&str> {
    styled
        .split("\x1b[38;2;")
        .skip(1)
        .filter_map(|s| s.split_once('m').map(|(colour, _)| colour))
        .collect()
}

/// Rendered with colour off.
fn bare(markdown: &str, width: usize) -> String {
    rendered(
        markdown,
        &Options {
            color: false,
            ..options(width)
        },
    )
}

/// A heading of each level, `# One` to `###### Six`.
const LEVELS: &str = "# One\n## Two\n### Three\n#### Four\n##### Five\n###### Six\n";

#[test]
fn headings_are_shown_without_marks_and_in_the_case_they_were_written() {
    assert_eq!(plain(LEVELS), "One\n═══\n\nTwo\n───\n\nThree\n\nFour\n\nFive\n\nSix\n");
    assert_eq!(lines("# macOS and iOS"), ["macOS and iOS", "═════════════"]);
}

#[test]
fn without_colour_only_the_headings_with_no_rule_are_marked() {
    assert_eq!(
        bare(LEVELS, WIDTH),
        "One\n═══\n\nTwo\n───\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six\n"
    );
    // A wrapped one lines up after its marks, and its words are still listed without them.
    let markdown = "### A heading too long to fit";
    assert_eq!(bare(markdown, NARROW), "### A heading too\n    long to fit\n");
    let found = render_lines(
        markdown,
        &Options {
            color: false,
            ..options(NARROW)
        },
    )
    .unwrap()
    .headings;
    assert_eq!(found[0].text, "A heading too long to fit");
}

#[test]
fn each_heading_level_has_a_style_of_its_own() {
    let expected = [
        (
            Theme::Dark,
            ["1;38;5;13", "1;38;5;14", "1;38;5;10", "1", "1;3", "2;3;38;5;7"],
        ),
        (
            Theme::Light,
            ["1;38;5;90", "1;38;5;25", "1;38;5;28", "1", "1;3", "3;38;5;240"],
        ),
    ];
    let words = ["One", "Two", "Three", "Four", "Five", "Six"];
    for (theme, styles) in expected {
        let out = rendered(
            LEVELS,
            &Options {
                theme,
                ..options(WIDTH)
            },
        );
        for (word, style) in words.into_iter().zip(styles) {
            let line = out.lines().find(|l| strip(l) == word).unwrap();
            assert!(line.starts_with(&format!("\x1b[{style}m{word}")), "{line:?}");
        }
    }
}

#[test]
fn a_wrapped_heading_has_a_rule_as_wide_as_its_widest_row() {
    let markdown = "# A first heading that goes on and on";
    assert_eq!(
        narrow(markdown),
        ["A first heading that", "goes on and on", "════════════════════"]
    );
    // The rule is styled like the words it is under.
    for line in ansi_at(markdown, NARROW).lines() {
        assert!(
            line.contains("38;5;13m") && line.contains('\x1b') && line.ends_with("\x1b[0m"),
            "{line:?}"
        );
    }
    assert_eq!(narrow("> # Quoted heading"), ["│ Quoted heading", "│ ══════════════"]);
    assert_eq!(lines("- item\n\n  ## In it"), ["• item", "  In it", "  ─────"]);
    assert_eq!(narrow("## 漢字"), ["漢字", "────"]);
}

#[test]
fn code_and_links_stay_inside_their_heading() {
    assert_eq!(
        lines("### The `--print` [flag](http://x/A)"),
        ["The `--print` flag (http://x/A)"]
    );
    assert_eq!(
        lines("# Use `--Print` [now](http://x/Path)")[0],
        "Use `--Print` now (http://x/Path)"
    );
    let out = linked("## See `x` in [the manual](http://m.org)", WIDTH);
    assert_eq!(strip(&out), "See `x` in the manual\n─────────────────────\n");
    assert!(
        out.contains("\x1b]8;id=md1;http://m.org\x1b\\\x1b[4mthe manual\x1b[24m"),
        "{out:?}"
    );
}

#[test]
fn emphasis_in_a_heading_does_not_end_the_heading_s_own_style() {
    assert!(ansi("### a *b* ~~c~~ d").contains("a \x1b[3mb\x1b[23m \x1b[9mc\x1b[29m d"));
    // These are slanted throughout.
    for markdown in ["##### a *b* **c** d", "###### a *b* **c** d"] {
        let out = ansi(markdown);
        assert!(!out.contains("\x1b[23m") && !out.contains("\x1b[22m"), "{out:?}");
    }
}

#[test]
fn underlined_headings_look_like_those_marked_with_hashes() {
    assert_eq!(ansi("Title\n====="), ansi("# Title"));
    assert_eq!(ansi("Sub *title*\n---"), ansi("## Sub *title*"));
    assert_eq!(bare("Title\n=====", WIDTH), "Title\n═════\n");
}

#[test]
fn an_empty_heading_takes_no_room() {
    let markdown = "a\n\n#\n\n###\n\nb\n\n##\n";
    assert_eq!(plain(markdown), "a\n\nb\n");
    assert_eq!(bare(markdown, WIDTH), "a\n\nb\n");
    assert_eq!(headings(markdown, WIDTH).1, []);
}

#[test]
fn inline_styles_are_switched_on_and_off() {
    let out = ansi("a **bold** *slanted* ~~gone~~ `code`");
    assert!(out.contains("\x1b[1mbold\x1b[22m"), "{out:?}");
    assert!(out.contains("\x1b[3mslanted\x1b[23m"), "{out:?}");
    assert!(out.contains("\x1b[9mgone\x1b[29m"), "{out:?}");
    assert!(out.contains("\x1b[38;5;14m`code`\x1b[39m"), "{out:?}");
}

#[test]
fn unordered_lists_nest_by_indentation() {
    assert_eq!(
        lines("- one\n- two\n  - inner\n- three\n"),
        ["• one", "• two", "  • inner", "• three"]
    );
}

#[test]
fn ordered_lists_count_from_their_first_number() {
    assert_eq!(
        lines("3. c\n4. d\n   1. inner\n5. e\n"),
        ["3. c", "4. d", "   1. inner", "5. e"]
    );
}

#[test]
fn task_lists_show_boxes() {
    assert_eq!(lines("- [x] done\n- [ ] todo\n"), ["• ☑ done", "• ☐ todo"]);
}

#[test]
fn blockquotes_are_prefixed_once_per_level() {
    assert_eq!(lines("> quoted\n> text"), ["│ quoted text"]);
    assert_eq!(lines("> > deeper"), ["│ │ deeper"]);
}

#[test]
fn a_known_language_is_highlighted_inside_a_labelled_border() {
    let markdown = "```rust\nfn main() { let x = \"s\"; }\n```";
    let out = lines(markdown);
    assert!(out[0].starts_with("┌─ rust ───"), "{out:?}");
    assert_eq!(out[1], "  fn main() { let x = \"s\"; }");
    assert!(out[2].starts_with("└───"), "{out:?}");
    assert!(highlight_colours(&ansi(markdown)).len() > 1);
}

#[test]
fn an_unknown_language_falls_back_to_plain_text() {
    let markdown = "```nosuchlanguage\nfn main() { let x = \"s\"; }\n```";
    assert_eq!(lines(markdown)[1], "  fn main() { let x = \"s\"; }");
    assert_eq!(highlight_colours(&ansi(markdown)).len(), 1);
}

/// The highlighter's regular expressions take minutes over a line like this one.
#[test]
fn a_very_long_line_of_code_is_left_plain_rather_than_waited_for() {
    let line = "a.".repeat(200 * 1024);
    for (lang, short) in [("r", "x <- \"s\" # short"), ("erlang", "X = \"s\". % short")] {
        let markdown = format!("```{lang}\n{short}\n{line}\n{short}\n```");
        let started = std::time::Instant::now();
        let styled = ansi(&markdown);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(10), "{lang} took {took:?}");
        let out: Vec<_> = strip(&styled).lines().map(str::to_owned).collect();
        assert_eq!(
            out[1..4],
            [format!("  {short}"), format!("  {line}"), format!("  {short}")]
        );
        assert!(out[4].starts_with("└───"), "{lang}");
        // The long line is in one colour, and the short ones around it are still highlighted.
        let styled: Vec<_> = styled.lines().collect();
        assert_eq!(highlight_colours(styled[2]).len(), 1, "{lang}");
        assert!(highlight_colours(styled[1]).len() > 1, "{lang}");
        assert!(highlight_colours(styled[3]).len() > 1, "{lang}");
    }
}

#[test]
fn a_line_of_code_at_the_limit_is_still_highlighted() {
    let fits = format!("x <- \"{}\"", "s".repeat(HIGHLIGHT_LINE_MAX - 8));
    assert_eq!(fits.len() + 1, HIGHLIGHT_LINE_MAX, "with its newline");
    assert!(highlight_colours(&ansi(&format!("```r\n{fits}\n```"))).len() > 1);
    assert_eq!(highlight_colours(&ansi(&format!("```r\n{fits}s\n```"))).len(), 1);
}

/// Lines that are each short enough can still be slow, and get slower as they go.
#[test]
fn highlighting_stops_when_a_document_has_had_its_time() {
    let markdown = "```r\nx <- \"s\"\n```\n\n```rust\nlet x = \"s\";\n```\n";
    let within = |time| {
        let mut out = Vec::new();
        render_within(markdown, &options(WIDTH), time, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    let unhurried = within(Duration::MAX);
    assert_eq!(unhurried, ansi(markdown));
    let code = |styled: &str| -> Vec<usize> {
        let rows = styled.lines().filter(|l| l.starts_with("  "));
        rows.map(|l| highlight_colours(l).len()).collect()
    };
    assert!(code(&unhurried).iter().all(|&colours| colours > 1), "{unhurried:?}");

    // The first line takes all the time there is, and more.
    let hurried = within(Duration::from_nanos(1));
    assert_eq!(code(&hurried)[1..], [1], "{hurried:?}");
    assert!(code(&hurried)[0] > 1, "{hurried:?}");
    assert_eq!(code(&within(Duration::ZERO)), [1, 1]);
    // Nothing is lost or moved by leaving the colour out.
    assert_eq!(strip(&hurried), strip(&unhurried));
}

#[test]
fn a_code_block_without_a_language_has_a_plain_border() {
    let out = lines("```\n# not a heading\n```");
    assert_eq!(out[0], format!("┌{}", "─".repeat(WIDTH - 1)));
    assert_eq!(out[1], "  # not a heading");
}

#[test]
fn tables_are_boxed_and_aligned_with_a_bold_header() {
    let markdown = "| name | n |\n|:---|--:|\n| a | 1 |\n| longer | 100 |\n";
    assert_eq!(
        lines(markdown),
        [
            "┌────────┬─────┐",
            "│ name   │   n │",
            "├────────┼─────┤",
            "│ a      │   1 │",
            "│ longer │ 100 │",
            "└────────┴─────┘",
        ]
    );
    assert!(ansi(markdown).contains("\x1b[1mname\x1b[22m"));
}

#[test]
fn styled_cells_are_measured_without_their_escapes() {
    let markdown = "| **H** | b |\n|---|---|\n| **bo** *it* ~~s~~ `c` | [l](http://x) |\n| one\ttab &#10; nl | y |\n";
    assert_eq!(
        lines(markdown),
        [
            "┌──────────────┬──────────────┐",
            "│ H            │ b            │",
            "├──────────────┼──────────────┤",
            "│ bo it s `c`  │ l (http://x) │",
            "│ one tab   nl │ y            │",
            "└──────────────┴──────────────┘",
        ]
    );
    let out = ansi(markdown);
    assert!(
        out.contains("\x1b[1mH\x1b[22m") && out.contains("\x1b[1mbo\x1b[22m"),
        "{out:?}"
    );
    assert!(out.contains("\x1b[38;5;14m`c`\x1b[39m"), "{out:?}");
}

#[test]
fn a_table_too_wide_for_its_quotation_or_list_is_narrowed_inside_it() {
    let markdown = "> | name | description |\n> |---|---|\n> | **mdview** | renders `markdown` in a terminal |\n";
    assert_eq!(
        narrow(markdown),
        [
            "│ ┌────────┬───────┐",
            "│ │ name   │ desc… │",
            "│ ├────────┼───────┤",
            "│ │ mdview │ rend… │",
            "│ └────────┴───────┘",
        ]
    );
    assert_eq!(
        lines("- item\n\n  | a |\n  |---|\n  | b |\n")[1..],
        ["  ┌───┐", "  │ a │", "  ├───┤", "  │ b │", "  └───┘"]
    );
}

#[test]
fn links_show_their_address() {
    assert_eq!(
        lines("see [the site](https://example.com) now"),
        ["see the site (https://example.com) now"]
    );
}

#[test]
fn an_image_is_labelled_once_by_its_alternative_text() {
    assert_eq!(lines("![a *cat*](pic.png \"title\")"), ["[image: a cat] (pic.png)"]);
    assert_eq!(lines("![](pic.png \"title\")"), ["[image: title] (pic.png)"]);
    assert_eq!(lines("![](pic.png)"), ["[image: pic.png]"]);
    assert_eq!(
        lines("[![a ![nested](x) badge](b.svg)](http://ci) done"),
        ["[image: a nested badge] (http://ci) done"]
    );
}

#[test]
fn strikethrough_and_bold_survive_code_and_links_inside_them() {
    for markdown in ["~~a `b` c~~", "~~a [b](http://x) c~~", "~~a ![b](x.png) c~~"] {
        let out = ansi(markdown);
        let last = out.find(" c").unwrap();
        assert!(!out[..last].contains("\x1b[0m"), "{out:?}");
        assert!(!out[..last].contains("\x1b[29m"), "{out:?}");
        assert!(out[last..].contains("\x1b[29m"), "{out:?}");
    }
    // Nested in itself, a style lasts until the outermost one ends.
    let out = ansi("**a __b__ c**");
    assert!(out.contains("\x1b[1ma b c\x1b[22m"), "{out:?}");
}

#[test]
fn long_labels_do_not_push_past_the_width() {
    let markdown = "x[^a-very-long-footnote-label-indeed]\n\n[^a-very-long-footnote-label-indeed]: text\n\n```a-very-long-language-name-indeed\n```\n";
    for line in ansi_at(markdown, NARROW).lines() {
        assert!(visible_width(line) <= NARROW, "{line:?}");
    }
}

#[test]
fn footnotes_are_marked_and_their_definitions_shown() {
    let markdown = "One[^1] and two[^note].\n\n[^1]: First.\n[^note]: Second, which is long enough to wrap.\n\n    More of it.\n\nEnd.";
    assert_eq!(
        plain(markdown),
        "One[^1] and two[^note].\n\n[^1]: First.\n[^note]: Second, which is long enough to\n         wrap.\n\n         More of it.\n\nEnd.\n"
    );
}

#[test]
fn blocks_are_separated_by_exactly_one_blank_line() {
    let markdown = "# T\n\npara\n\n- a\n- b\n  - c\n- d\n\n> q\n\n1. e\n\n```\nf\n```\n\n---\n## U\n<div>g</div>\n\n| h |\n|---|\n\nlast\n";
    let out = plain(markdown);
    assert!(!out.starts_with('\n') && !out.ends_with("\n\n"), "{out:?}");
    assert!(!out.contains("\n\n\n"), "{out:?}");
    let blocks: Vec<usize> = out.trim_end().split("\n\n").map(|b| b.lines().count()).collect();
    // Heading and rule, paragraph, list, quote, list, code, rule, heading, HTML, table, paragraph.
    assert_eq!(blocks, [2, 1, 4, 1, 1, 3, 1, 2, 1, 3, 1], "{out}");
}

#[test]
fn tight_lists_have_no_blank_lines_and_loose_ones_do() {
    assert_eq!(plain("- a\n  - b\n- c\n"), "• a\n  • b\n• c\n");
    assert_eq!(plain("- a\n  ```\n  x\n  ```\n- c\n").lines().count(), 5);
    assert_eq!(plain("- a\n\n- b\n\n  more\n- c\n"), "• a\n\n• b\n\n  more\n\n• c\n");
    assert_eq!(plain("- [x] a\n\n- [ ] b\n"), "• ☑ a\n\n• ☐ b\n");
}

#[test]
fn a_blank_line_in_a_quotation_keeps_its_bar() {
    assert_eq!(plain("> a\n>\n> b\n> > c\n\nd"), "│ a\n│\n│ b\n│\n│ │ c\n\nd\n");
}

const END: &str = "\x1b[24m\x1b]8;;\x1b\\";

#[test]
fn a_clickable_link_hides_its_address() {
    let out = linked("see [the site](https://example.com/a) now", WIDTH);
    assert_eq!(
        out,
        format!("see \x1b]8;id=md1;https://example.com/a\x1b\\\x1b[4mthe site{END} now\n")
    );
    assert_eq!(
        strip(&linked("<https://x.org> <me@x.org> [](http://e.org)", 60)),
        "https://x.org me@x.org http://e.org\n"
    );
    assert!(linked("<me@x.org>", WIDTH).contains(";mailto:me@x.org\x1b"));
    assert!(linked("![pic](https://x.org/p.png)", WIDTH).contains(";https://x.org/p.png\x1b"));
}

#[test]
fn an_address_is_kept_where_hiding_it_would_lose_or_mislead() {
    // Not something to click on, so it stays as text.
    for url in ["docs/a.md", "#part", "file:///etc/passwd", "javascript:x"] {
        let out = linked(&format!("[here]({url})"), 60);
        assert!(!out.contains("\x1b]8"), "{out:?}");
        assert_eq!(strip(&out), format!("here ({url})\n"));
    }
    let out = strip(&linked("[https://good.example](https://evil.example)", 80));
    assert_eq!(out, "https://good.example (https://evil.example)\n");
}

/// The address shown after a clickable link's words, if one is.
fn address_after(words: &str, url: &str) -> Option<String> {
    let out = strip(&linked(&format!("[{words}]({url})"), 200));
    let (_, address) = out.trim_end().rsplit_once(" (")?;
    Some(address.trim_end_matches(')').to_string())
}

#[test]
fn words_that_pass_for_another_address_do_not_hide_the_real_one() {
    let evil = "https://evil.example/";
    for words in [
        "google.com/login",
        "google.com",
        "https:/\u{200B}/google.com/login",
        "https∶//google.com",
        "https:／／google.com",
        "WWW.google.com",
        "www.google.com/a b",
        "HTTPS://google.com",
        "https:/google.com",
        "https:\\\\google.com",
        "`google.com`",
        "**google**.com",
        "user@google.com",
        "evil.example.google.com",
        "google.com:443",
        // Each with a letter that only looks like the Latin one.
        "еvil.example",
        "evil.exаmple/",
    ] {
        assert_eq!(address_after(words, evil).as_deref(), Some(evil), "{words:?}");
    }
    // A whole address that isn't this one, though on the same host.
    assert_eq!(
        address_after("https://evil.example/safe", "https://evil.example/not").as_deref(),
        Some("https://evil.example/not")
    );
}

#[test]
fn words_that_say_nothing_else_about_where_a_link_goes_hide_its_address() {
    for (words, url) in [
        ("docs", "https://example.com/docs"),
        ("the docs, v1.2. Read them", "https://example.com/docs"),
        ("Read this.", "https://example.com/docs"),
        ("example.com", "https://example.com/docs"),
        ("Example.COM/docs", "https://www.example.com/docs?x=1#y"),
        ("example.com", "HTTPS://user@EXAMPLE.com:8443/"),
        ("me@example.com", "mailto:me@example.com"),
        ("note: see below", "https://example.com"),
        ("https://example.com/docs", "https://example.com/docs"),
        ("münchen", "https://example.com"),
    ] {
        assert_eq!(address_after(words, url), None, "{words:?} {url:?}");
    }
}

#[test]
fn the_host_of_an_address_is_found() {
    for (address, expected) in [
        ("https://user:pw@www.example.com:8080/path?q#f", "example.com"),
        ("example.com/login", "example.com"),
        ("example.com.", "example.com"),
        ("localhost:8080/x", "localhost"),
        ("mailto:me@example.com", "example.com"),
        ("//example.com/x", "example.com"),
        ("", ""),
    ] {
        assert_eq!(host(address), expected, "{address:?}");
    }
    assert_eq!(scheme("https://x"), Some(("https", "//x")));
    assert_eq!(scheme("x.org:80/a"), None);
    assert_eq!(scheme("1a:b"), None);
    assert_eq!(fold("HTTPS∶／／Ex。com"), "https://ex.com");
}

#[test]
fn nothing_in_an_address_can_break_out_of_a_hyperlink() {
    assert_eq!(
        hyperlink_target("http://x/a b&é^[").as_deref(),
        Some("http://x/a%20b&%C3%A9^[")
    );
    assert_eq!(hyperlink_target(&format!("http://{}", "a".repeat(3000))), None);
    // The two bytes that would end the sequence, ESC and a backslash, as entities.
    let out = linked("[x](http://e/&#27;&#92;end)", WIDTH);
    assert!(out.contains(";http://e/^[\\end\x1b\\"), "{out:?}");
}

#[test]
fn a_wrapped_link_is_clickable_on_every_line_and_ends_on_each() {
    let out = linked("go to [the very long manual of everything](http://x.org) today", NARROW);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    for line in &lines[..2] {
        assert_eq!(line.matches("\x1b]8;id=md1;http://x.org\x1b\\").count(), 1, "{line:?}");
        assert_eq!(line.matches("\x1b]8;;\x1b\\").count(), 1, "{line:?}");
    }
    assert!(!lines[2].contains('\x1b'), "{lines:?}");
    for width in [12, NARROW] {
        for line in linked(EVERYTHING, width).lines() {
            assert!(visible_width(line) <= width, "{line:?}");
            let opened = line.matches("\x1b]8;id=").count();
            assert_eq!(opened, line.matches("\x1b]8;;\x1b\\").count(), "{line:?}");
        }
    }
}

#[test]
fn a_link_inside_a_link_does_not_split_it() {
    let out = linked("[see <me@inner.org> now](http://outer.org) after", 80);
    assert_eq!(out.matches("\x1b]8;id=").count(), 1, "{out:?}");
    assert!(out.contains(&format!("now{END} after")), "{out:?}");
    assert_eq!(
        lines("[a <http://i.org>](http://o.org)"),
        ["a http://i.org (http://o.org)"]
    );
}

#[test]
fn nothing_in_a_heading_changes_its_colour() {
    let out = ansi("# `a` ![b](c.png) [d](http://e) f[^1]\n\n[^1]: g");
    let heading = out.lines().next().unwrap();
    assert!(
        !heading.contains("\x1b[39m") && !heading.contains("38;5;8"),
        "{heading:?}"
    );
}

#[test]
fn links_work_in_headings_and_table_cells() {
    let out = linked(
        "## [Head](http://h.org)\n\n| a |\n|---|\n| [cell text that is long](http://c.org) |\n",
        NARROW,
    );
    assert!(out.contains(";http://h.org\x1b"), "{out:?}");
    let row = out.lines().find(|l| l.contains("http://c.org")).unwrap();
    assert!(row.contains("…\x1b]8;;\x1b\\"), "{row:?}");
    assert_eq!(visible_width(row), NARROW);
}

#[test]
fn the_light_theme_has_its_own_colours_and_the_same_text() {
    let markdown = "# H\n\n## I\n\n> `c`\n\n```rust\nfn main() { let x = \"s\"; }\n```\n\n| a |\n|---|\n\n---\n";
    let dark = ansi(markdown);
    let light = rendered(
        markdown,
        &Options {
            theme: Theme::Light,
            ..options(WIDTH)
        },
    );
    assert_eq!(strip(&dark), strip(&light));
    for code in ["38;5;90m", "38;5;25m", "38;5;125m", "38;5;243m"] {
        assert!(light.contains(code) && !dark.contains(code), "{code}: {light:?}");
    }
    for code in ["38;5;13m", "38;5;14m", "38;5;8m"] {
        assert!(!light.contains(code), "{code}: {light:?}");
    }
    assert!(highlight_colours(&light).is_disjoint(&highlight_colours(&dark)));
}

#[test]
fn solarized_themes_use_exact_colours_and_the_solarized_syntax_themes() {
    const ACCENTS: [&str; 3] = ["38;2;211;54;130", "38;2;38;139;210", "38;2;133;153;0"];
    let markdown = format!("{LEVELS}\n`c`\n\n---\n\n```rust\nfn main() {{ let x = \"s\"; }}\n```\n");
    for (theme, syntax, muted, sixth) in [
        (
            Theme::SolarizedDark,
            "Solarized (dark)",
            "38;2;88;110;117",
            "2;3;38;2;147;161;161",
        ),
        (
            Theme::SolarizedLight,
            "Solarized (light)",
            "38;2;147;161;161",
            "3;38;2;88;110;117",
        ),
    ] {
        assert_eq!(theme.palette().syntax, syntax);
        assert!(HIGHLIGHT.1.themes.contains_key(syntax), "{syntax}");
        let out = rendered(
            &markdown,
            &Options {
                theme,
                ..options(WIDTH)
            },
        );
        assert_eq!(strip(&out), strip(&ansi(&markdown)));
        let [first, second, third] = ACCENTS;
        for (word, style) in [
            ("One", format!("1;{first}")),
            ("Two", format!("1;{second}")),
            ("Three", format!("1;{third}")),
            ("Four", "1".to_string()),
            ("Five", "1;3".to_string()),
            ("Six", sixth.to_string()),
        ] {
            let line = out.lines().find(|l| strip(l) == word).unwrap();
            assert!(line.starts_with(&format!("\x1b[{style}m{word}")), "{line:?}");
        }
        assert!(out.contains("\x1b[38;2;42;161;152m`c`"), "{out:?}");
        assert!(out.contains(&format!("\x1b[{muted}m───")), "{out:?}");
        // Nothing from the terminal's own palette.
        assert!(!out.contains("38;5;"), "{out:?}");
        // The string in the code is Solarized's cyan.
        let code = out.lines().find(|l| strip(l).contains("fn main")).unwrap();
        assert!(code.contains("\x1b[38;2;42;161;152m"), "{code:?}");
    }
}

#[test]
fn front_matter_at_the_start_is_hidden() {
    for matter in [
        "---\ntitle: x\ntags: [a]\n---\n",
        "---\ntitle: x\n...\n",
        "+++\ntitle = \"x\"\n+++\n",
        "\u{feff}---\r\ntitle: x\r\n---\r\n",
    ] {
        assert_eq!(plain(&format!("{matter}\n# Body\n")), "Body\n════\n", "{matter:?}");
    }
    assert_eq!(plain("---\ntitle: x\n---\n"), "");
}

#[test]
fn only_front_matter_is_hidden() {
    // A rule, then text.
    assert_eq!(lines("---\n\ntext\n\n---\n").len(), 3);
    // Never closed.
    assert_eq!(lines("---\ntitle: x")[1], "title: x");
    // Between two rules further down.
    let out = plain("intro\n\n---\nkept\n---\n\n+++\nalso\n+++\n");
    assert!(out.contains("kept") && out.contains("also"), "{out:?}");
}

#[test]
fn br_breaks_the_line_however_it_is_written() {
    for tag in ["<br>", "<br/>", "<br />", "<BR>"] {
        assert_eq!(lines(&format!("Term{tag}inline")), ["Term", "inline"], "{tag}");
        // Nor does the space around it indent the new line.
        assert_eq!(lines(&format!("Term {tag} inline")), ["Term", "inline"], "{tag}");
        assert_eq!(lines(&format!("Term{tag}\ninline")), ["Term", "inline"], "{tag}");
    }
    assert_eq!(lines("- one<br>two"), ["• one", "  two"]);
    assert_eq!(lines("> one<br>two"), ["│ one", "│ two"]);
    assert_eq!(plain("a<br><br>b"), "a\n\nb\n");
    // Where there is only one line, it is a space.
    assert_eq!(lines("### one<br>two"), ["one two"]);
    assert_eq!(lines("| a<br>b |\n|---|")[1], "│ a b │");
    assert_eq!(lines("![a<br>b](p.png)"), ["[image: a b] (p.png)"]);
}

#[test]
fn other_html_is_shown_dimmed() {
    assert_eq!(
        lines("press <kbd>q</kbd> <!-- note --> now"),
        ["press <kbd>q</kbd> <!-- note --> now"]
    );
    assert!(ansi("a <b>c</b>").contains("\x1b[38;5;8m<b>\x1b[39mc"));
    assert_eq!(lines("<div>\n  text\n</div>"), ["<div>", "  text", "</div>"]);
    for line in ansi("<div>\n  text\n</div>").lines() {
        assert!(line.starts_with("\x1b[38;5;8m"), "{line:?}");
    }
    assert_eq!(lines("<brief>x</brief>")[0], "<brief>x</brief>");
    // Link words made of HTML are still words, so the address is not lost.
    assert_eq!(lines("[<i>x</i>](http://e.org)"), ["<i>x</i> (http://e.org)"]);
}

fn headings(markdown: &str, width: usize) -> (Vec<String>, Vec<Heading>) {
    let rendered = render_lines(markdown, &options(width)).unwrap();
    (rendered.lines, rendered.headings)
}

#[test]
fn headings_are_listed_with_the_line_each_starts_on() {
    let markdown = "intro\n\n# One `two`\n\ntext that is long enough to wrap over lines\n\n## A heading too long to fit\n\n```\n# not one\n```\n\n- ### In [a](http://x) list\n\n> #### In a quote\n\n| t |\n|---|\n\nSetext<br>heading\n---\n";
    let (lines, found) = headings(markdown, NARROW);
    let found: Vec<(usize, &str, String)> = found
        .iter()
        .map(|h| (h.level, h.text.as_str(), strip(&lines[h.line])))
        .collect();
    let expected = [
        (1, "One `two`", "One `two`"),
        (2, "A heading too long to fit", "A heading too long"),
        (3, "In a (http://x) list", "  In a (http://x)"),
        (4, "In a quote", "│ In a quote"),
        (2, "Setext heading", "Setext heading"),
    ];
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for ((level, text, line), (want_level, want_text, want_line)) in found.into_iter().zip(expected) {
        assert_eq!((level, text, line.trim_end()), (want_level, want_text, want_line));
    }
}

#[test]
fn a_heading_s_line_is_right_whatever_comes_before_it() {
    let markdown = format!("{EVERYTHING}\n\na<br><br>b<br>\n\n## Last\n\n[^n]\n\n[^n]: note\n\n# End");
    for width in [12, NARROW, 33, 80] {
        let (lines, found) = headings(&markdown, width);
        assert_eq!(found.len(), 4, "{width}: {found:?}");
        for heading in found {
            let line = strip(&lines[heading.line]);
            let first = heading.text.chars().next().unwrap();
            assert!(line.starts_with(first), "{width}: {heading:?} {line:?}");
        }
    }
}

#[test]
fn the_lines_of_code_blocks_are_listed_with_what_comes_before_the_code() {
    let markdown = "```\na\n\nb\n```\n\ntext\n\n> - item\n>\n>   ```sh\n>   c\n>   ```\n\n```\n```\n";
    let rendered = render_lines(markdown, &options(WIDTH)).unwrap();
    let regions: Vec<(Vec<String>, usize)> = rendered
        .code
        .iter()
        .map(|r| {
            (
                rendered.lines[r.lines.clone()].iter().map(|l| strip(l)).collect(),
                r.fixed,
            )
        })
        .collect();
    let expected: [(&[&str], usize); 3] = [(&["  a", "  ", "  b"], 2), (&["│     c"], 6), (&[], 2)];
    assert_eq!(regions.len(), expected.len(), "{regions:?}");
    for ((lines, fixed), (want_lines, want_fixed)) in regions.into_iter().zip(expected) {
        assert_eq!(
            (lines, fixed),
            (want_lines.iter().map(|&l| l.to_string()).collect(), want_fixed)
        );
    }
}

#[test]
fn a_rule_spans_the_width() {
    assert_eq!(lines("---"), ["─".repeat(WIDTH)]);
}

#[test]
fn paragraphs_wrap_between_words() {
    assert_eq!(
        narrow("The quick brown fox jumps over the lazy dog and keeps on running."),
        [
            "The quick brown fox",
            "jumps over the lazy",
            "dog and keeps on",
            "running."
        ]
    );
}

#[test]
fn soft_breaks_are_spaces_and_hard_breaks_start_a_line() {
    assert_eq!(narrow("one\ntwo  \nthree\\\nfour"), ["one two", "three", "four"]);
    assert_eq!(narrow("Two lines\nof title\n===")[0], "Two lines of title");
}

#[test]
fn a_style_that_crosses_a_break_is_on_both_lines() {
    let out = ansi_at("plain words **then a long bold run** end", NARROW);
    let lines: Vec<&str> = out.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(
        lines,
        ["plain words \x1b[1mthen a\x1b[0m", "\x1b[1mlong bold run\x1b[22m end"]
    );

    let code = ansi_at("some text `let x = 1; let y = 2;`", NARROW);
    let lines: Vec<&str> = code.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(
        lines,
        [
            "some text \x1b[38;5;14m`let x =\x1b[0m",
            "\x1b[38;5;14m1; let y = 2;`\x1b[39m"
        ]
    );
}

#[test]
fn list_items_hang_under_their_text() {
    assert_eq!(
        narrow("- an item that is rather long\n  - a nested one that is long too\n- last"),
        [
            "• an item that is",
            "  rather long",
            "  • a nested one",
            "    that is long too",
            "• last"
        ]
    );
    assert_eq!(
        narrow("10. the tenth item in this list\n"),
        ["10. the tenth item", "    in this list"]
    );
}

#[test]
fn task_items_hang_under_the_text_after_the_box() {
    assert_eq!(
        narrow("- [x] a finished task with words"),
        ["• ☑ a finished task", "    with words"]
    );
    assert_eq!(narrow("- [ ] a task  \nhard broken"), ["• ☐ a task", "    hard broken"]);
}

#[test]
fn later_blocks_of_a_list_item_stay_indented() {
    let out = narrow("- first\n\n  a second paragraph of the item\n\n  ```\n  code\n  ```\n\nafter");
    assert_eq!(
        out,
        [
            "• first",
            "  a second paragraph",
            "  of the item",
            "  ┌─────────────────",
            "    code",
            "  └─────────────────",
            "after"
        ]
    );
}

#[test]
fn blockquotes_keep_their_bar_on_every_line() {
    assert_eq!(
        narrow("> a quotation long enough to need wrapping  \n> and a hard break"),
        [
            "│ a quotation long",
            "│ enough to need",
            "│ wrapping",
            "│ and a hard break"
        ]
    );
    assert_eq!(
        narrow("> > twice quoted and also long"),
        ["│ │ twice quoted and", "│ │ also long"]
    );
    assert_eq!(
        narrow("> - a quoted list item which wraps\n>\n> ```\n> x\n> ```"),
        [
            "│ • a quoted list",
            "│   item which wraps",
            "│",
            "│ ┌─────────────────",
            "│   x",
            "│ └─────────────────"
        ]
    );
}

#[test]
fn a_word_longer_than_the_width_is_broken() {
    assert_eq!(
        narrow("see abcdefghijklmnopqrstuvwxyz0123456789ABCD now"),
        ["see", "abcdefghijklmnopqrst", "uvwxyz0123456789ABCD", "now"]
    );
    // Next to a bullet, the word starts beside it rather than leaving the bullet alone.
    assert_eq!(
        narrow("- abcdefghijklmnopqrstuvwxyz"),
        ["• abcdefghijklmnopqr", "  stuvwxyz"]
    );
}

#[test]
fn a_link_may_break_before_its_address() {
    assert_eq!(
        narrow("read [the manual](https://example.com/a/very/long/path)"),
        ["read the manual", "(https://example.com", "/a/very/long/path)"]
    );
}

#[test]
fn wide_characters_take_two_columns() {
    assert_eq!(narrow("漢字漢字漢字漢字漢字漢字"), ["漢字漢字漢字漢字漢字", "漢字"]);
    assert_eq!(
        narrow("🎉🎉🎉 party 🎉🎉🎉 party time"),
        ["🎉🎉🎉 party 🎉🎉🎉", "party time"]
    );
}

#[test]
fn code_blocks_are_not_wrapped() {
    let code = "let a_very_long_name = another_very_long_name + 1;";
    let out = narrow(&format!("```rust\n{code}\n```"));
    assert_eq!(out[1], format!("  {code}"));
    assert_eq!(out.len(), 3);
    assert_eq!(narrow(&format!("    {code}"))[1], format!("  {code}"));
}

/// Something of everything that gets laid out, with code short enough not to need to be.
const EVERYTHING: &str = "\
# A first heading that goes on and on
## 第二の見出しはとても長いです

Some **bold words, _some of them slanted_, and ~~struck~~** then `inline code here` and a
[link](https://example.com/with/a/long/path/indeed) supercalifragilisticexpialidocious.

- one item with quite a lot of text in it
  1. nested and ordered, also with a lot of text
     - [x] and a task, three levels down, with text

> quoted text that is long enough to wrap
> > and quoted again, with `code` in it
> - and a list in the quote that wraps

| one | two |
|-----|-----|
| a cell with text | another cell with text |

---

```sh
ls
```

![alt](a/rather/long/path/to/picture.png)

<div class=\"note\">some raw html that is long</div>
";

/// An OSC title change, a screen clear, a C1 CSI and a DEL, raw and as entities.
const EVIL: &str = "\x1b]0;evil\x07\x1b[2J\u{9b}31m\x7f&#27;&#x9b;";

/// `EVIL` in every place a document can put text.
fn hostile() -> String {
    format!(
        "# head {EVIL}\n\n## `h {EVIL}`\n\ntext {EVIL} **bold {EVIL}** `code {EVIL}`\n\n\
         ```rust {EVIL}\nlet s = \"{EVIL}\"; // {EVIL}\n```\n\n```\n{EVIL}\n```\n\n    indented {EVIL}\n\n\
         [link {EVIL}](<http://x/{EVIL}> \"title {EVIL}\") [l](http://x/&#27;&#7;&#10; '&#27;')\n\n\
         ![alt {EVIL}](<p/{EVIL}.png> \"title {EVIL}\") ![](q&#27;.png)\n\n<http://auto/{EVIL}>\n\n\
         <div title=\"{EVIL}\">\n{EVIL}\n</div>\n\ninline <b {EVIL}>html</b>\n\n\
         | h {EVIL} | `{EVIL}` |\n|---|---|\n| c {EVIL} | [c](http://x/{EVIL}) |\n\n\
         > quote {EVIL}\n\n- item {EVIL}\n\nnote[^{EVIL}]\n\n[^{EVIL}]: definition {EVIL}\n\n\
         ---\n\ncrlf\r\nlone\rreturn&#13;\n"
    )
}

/// The control characters left in `out` once mdview's own styling is taken away.
fn stray_controls(out: &str) -> Vec<char> {
    strip(out).chars().filter(|&c| c.is_control() && c != '\n').collect()
}

#[test]
fn the_document_cannot_send_anything_to_the_terminal() {
    for width in [NARROW, 200] {
        let out = ansi_at(&hostile(), width);
        assert_eq!(stray_controls(&out), Vec::<char>::new(), "{out:?}");
        // `strip` removes anything shaped like SGR, so check none of the document's own got through.
        for sequence in ["\x1b]0", "\x1b[2J", "\x1b]8;;http://x/&", "\x1b[31m", "\x1b\x1b"] {
            assert!(!out.contains(sequence), "{sequence:?} in {out:?}");
        }
    }
    // Still there to be seen.
    let out = plain("a\x1b[2Jb &#27; &#x9b;");
    assert!(out.contains("a^[[2Jb ^[ <9B>"), "{out:?}");
}

/// A right-to-left override or a zero-width space shows nothing itself, and makes what is around it
/// read as something else.
#[test]
fn characters_that_reorder_or_hide_text_are_shown_wherever_they_are() {
    let markdown = "# Head\u{202E}ing\n\npara\u{2066}graph *em\u{200F}ph* `co\u{200B}de` [li\u{202D}nk](http://x.org/a\u{200E}b) \
                    ![al\u{2067}t](p.png) &#x202E; &#8203; note[^a\u{061C}b]\n\n\
                    ```rust\nlet access = \"user\u{202E} // admin\u{2069}\";\n```\n\n\
                    | ce\u{FEFF}ll |\n|---|\n| b\u{2060}ody |\n\n> quo\u{202C}te\n\n- it\u{E0041}em\n\n\
                    <b\u{202B}>\n\n[^a\u{061C}b]: foot\u{2068}note\n";
    let hidden = |out: &str| {
        out.chars()
            .filter(|&c| crate::sanitize::is_invisible(c))
            .collect::<String>()
    };
    for (out, what) in [
        (ansi_at(markdown, 200), "coloured"),
        (linked(markdown, 200), "with links"),
        (bare(markdown, 200), "plain"),
        (ansi_at(markdown, NARROW), "narrow"),
    ] {
        assert_eq!(hidden(&out), "", "{what}: {out:?}");
    }
    let out = bare(markdown, 200);
    for shown in [
        "Head<U+202E>ing",
        "para<U+2066>graph em<U+200F>ph `co<U+200B>de` li<U+202D>nk (http://x.org/a<U+200E>b)",
        "[image: al<U+2067>t]",
        "<U+202E> <U+200B> note[^a<U+061C>b]",
        "let access = \"user<U+202E> // admin<U+2069>\";",
        "ce<U+FEFF>ll",
        "b<U+2060>ody",
        "quo<U+202C>te",
        "it<U+E0041>em",
        "<b<U+202B>>",
        "[^a<U+061C>b]: foot<U+2068>note",
    ] {
        assert!(out.contains(shown), "{shown:?} not in {out:?}");
    }
    // Counted at the width it is shown at.
    for line in ansi_at(markdown, NARROW).lines().filter(|l| !l.contains("access")) {
        assert!(visible_width(line) <= NARROW, "{line:?}");
    }
    // An emoji made of several keeps the joiners that make it one.
    assert_eq!(plain("👩\u{200D}🚀 می\u{200C}خواهم"), "👩\u{200D}🚀 می\u{200C}خواهم\n");
}

#[test]
fn the_document_cannot_escape_through_a_hyperlink() {
    for width in [NARROW, 200] {
        let out = linked(&hostile(), width);
        assert_eq!(stray_controls(&out), Vec::<char>::new(), "{out:?}");
        let payloads: Vec<&str> = out
            .split("\x1b]8;")
            .skip(1)
            .map(|link| link.split_once("\x1b\\").expect("an unterminated hyperlink").0)
            .collect();
        assert_ne!(payloads, [] as [&str; 0]);
        for payload in payloads {
            assert!(payload.bytes().all(|b| b.is_ascii_graphic()), "{payload:?}");
        }
    }
}

#[test]
fn carriage_returns_end_lines_instead_of_being_shown() {
    assert_eq!(lines("```\r\na\r\nb\rc\r\n```\r\n")[1..4], ["  a", "  b", "  c"]);
}

#[test]
fn without_colour_there_are_no_escapes_and_the_layout_is_the_same() {
    for width in [12, NARROW, 80] {
        for markdown in [EVERYTHING.to_string(), hostile()] {
            // Even if links are asked for.
            let bare = rendered(
                &markdown,
                &Options {
                    color: false,
                    links: true,
                    theme: Theme::Light,
                    width,
                },
            );
            assert!(!bare.contains('\x1b'), "{bare:?}");
            assert_eq!(bare, strip(&ansi_at(&markdown, width)), "{width}");
        }
    }
}

#[test]
fn no_line_is_wider_than_the_width() {
    for width in [12, NARROW, 33, 80] {
        let marked = bare(
            "###### A heading of the lowest level, with supercalifragilistic words",
            width,
        );
        for line in ansi_at(EVERYTHING, width).lines().chain(marked.lines()) {
            assert!(visible_width(line) <= width, "{width}: {line:?}");
        }
    }
}

#[test]
fn every_line_can_be_drawn_on_its_own() {
    for line in ansi_at(EVERYTHING, NARROW).lines() {
        // Laying a line out again closes any style it leaves open, which would change it.
        let mut again = Vec::new();
        let mut wrapper = Wrapper::new(&mut again, 1000, String::new());
        wrapper.write_all(line.as_bytes()).unwrap();
        wrapper.finish().unwrap();
        assert_eq!(String::from_utf8(again).unwrap(), line);
    }
}
