//! Markdown to styled terminal text.

use crate::sanitize;
use crate::theme::{self, Palette};
use crate::wrap::Wrapper;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};
use std::io::{self, Write};
use std::sync::LazyLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;
use unicode_width::UnicodeWidthStr;

/// Loaded on the first code block only, as it costs far more than the rest of a render, and then
/// kept, because the pager renders again whenever the terminal changes width.
static HIGHLIGHT: LazyLock<(SyntaxSet, ThemeSet)> =
    LazyLock::new(|| (SyntaxSet::load_defaults_newlines(), ThemeSet::load_defaults()));

/// How to render a document.
#[derive(Clone, Copy)]
pub(crate) struct Options {
    /// Style the output. Without it there are no escape sequences at all; the layout is the same.
    pub(crate) color: bool,
    /// The columns to lay out for.
    pub(crate) width: usize,
}

/// Renders `markdown` to `out` as text laid out for `options.width` columns: prose is wrapped,
/// rules and borders are sized to fit, and code is left as it is.
pub(crate) fn render(markdown: &str, options: &Options, out: &mut impl Write) -> io::Result<()> {
    use pulldown_cmark::Options as Syntax;
    let syntax =
        Syntax::ENABLE_TABLES | Syntax::ENABLE_FOOTNOTES | Syntax::ENABLE_STRIKETHROUGH | Syntax::ENABLE_TASKLISTS;
    // CR and CR LF end lines too; left in, they would be spelled out as `^M`.
    let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let mut renderer = Renderer::new(*options);
    let quote_bar = format!("{}│{} ", renderer.sgr(renderer.palette.muted), renderer.sgr("0"));
    let mut out = Wrapper::new(out, options.width, quote_bar);
    // Nothing from the document reaches the renderer without being sanitised.
    renderer.render(Parser::new_ext(&markdown, syntax).map(sanitize::event), &mut out)?;
    out.finish()
}

struct Renderer {
    options: Options,
    palette: &'static Palette,
    list_stack: Vec<Option<u64>>,
    in_code_block: bool,
    code_block_lang: Option<String>,
    code_block_buf: String,
    heading_level: Option<HeadingLevel>,
    heading_buf: String,
    link_url: Option<String>,
    bold: bool,
    italic: bool,
}

impl Renderer {
    fn new(options: Options) -> Self {
        Renderer {
            options,
            palette: &theme::DARK,
            list_stack: Vec::new(),
            in_code_block: false,
            code_block_lang: None,
            code_block_buf: String::new(),
            heading_level: None,
            heading_buf: String::new(),
            link_url: None,
            bold: false,
            italic: false,
        }
    }

    /// The escape sequence for the SGR `parameters`, or nothing when output is plain.
    fn sgr(&self, parameters: &str) -> String {
        if self.options.color {
            format!("\x1b[{parameters}m")
        } else {
            String::new()
        }
    }

    fn style<W: Write>(&self, out: &mut Wrapper<W>, parameters: &str) -> io::Result<()> {
        out.write_all(self.sgr(parameters).as_bytes())
    }

    fn render<'a, I, W>(&mut self, parser: I, out: &mut Wrapper<W>) -> io::Result<()>
    where
        I: Iterator<Item = Event<'a>>,
        W: Write,
    {
        for event in parser {
            self.handle_event(event, out)?;
        }
        Ok(())
    }

    fn handle_event<W: Write>(&mut self, event: Event, out: &mut Wrapper<W>) -> io::Result<()> {
        match event {
            Event::Start(tag) => self.start_tag(tag, out)?,
            Event::End(tag) => self.end_tag(tag, out)?,
            Event::Text(text) => self.emit_text(text.as_ref(), out)?,
            Event::Code(code) => self.inline_code(code.as_ref(), out)?,
            Event::SoftBreak => self.emit_text(" ", out)?,
            // A heading is written in one go at its end, so a break inside it can only be a space.
            Event::HardBreak if self.heading_level.is_some() => self.heading_buf.push(' '),
            Event::HardBreak => writeln!(out)?,
            Event::Rule => self.horizontal_rule(out)?,
            Event::TaskListMarker(checked) => {
                write!(out, "{} ", if checked { "☑" } else { "☐" })?;
                // Wrapped text lines up after the box, not under it.
                let column = out.hang();
                out.set_indent(column);
            }
            Event::Html(html) => write!(out, "{html}")?,
            _ => {}
        }
        Ok(())
    }

    fn start_tag<W: Write>(&mut self, tag: Tag, out: &mut Wrapper<W>) -> io::Result<()> {
        match tag {
            Tag::Heading { level, .. } => {
                self.heading_level = Some(level);
                self.heading_buf.clear();
            }
            Tag::Strong => {
                self.bold = true;
                self.style(out, "1")?;
            }
            Tag::Emphasis => {
                self.italic = true;
                self.style(out, "3")?;
            }
            Tag::Strikethrough => {
                self.style(out, "9")?;
            }
            Tag::CodeBlock(kind) => {
                self.in_code_block = true;
                self.code_block_lang = match kind {
                    CodeBlockKind::Fenced(lang) if !lang.is_empty() => Some(lang.to_string()),
                    _ => None,
                };
                self.code_block_buf.clear();
                writeln!(out)?;
                out.set_preformatted(true);
                let border_len = border_len(out);
                self.style(out, self.palette.muted)?;
                if let Some(lang) = &self.code_block_lang {
                    let bar = "─".repeat(border_len.saturating_sub(lang.width() + 3));
                    writeln!(out, "┌─ {lang} {bar}")?;
                } else {
                    writeln!(out, "┌{}", "─".repeat(border_len))?;
                }
                self.style(out, "0")?;
            }
            Tag::BlockQuote(_kind) => {
                out.push_quote();
                writeln!(out)?;
            }
            Tag::List(start) => {
                if self.list_stack.is_empty() {
                    writeln!(out)?;
                }
                self.list_stack.push(start);
            }
            Tag::Item => {
                let bullet = match self.list_stack.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{n}. ");
                        *n += 1;
                        s
                    }
                    Some(None) => "• ".to_string(),
                    None => String::new(),
                };
                write!(out, "\n{bullet}")?;
                // Everything else in the item, nested lists included, lines up after the bullet.
                let column = out.hang();
                out.push_indent(column);
            }
            Tag::Link { dest_url, .. } => {
                self.link_url = Some(dest_url.to_string());
            }
            Tag::Image { dest_url, title, .. } => {
                self.style(out, self.palette.muted)?;
                let label = if title.is_empty() {
                    dest_url.as_ref()
                } else {
                    title.as_ref()
                };
                write!(out, "[image: {label}]")?;
                self.style(out, "0")?;
            }
            Tag::Table(_) => writeln!(out)?,
            Tag::TableHead => self.style(out, "1")?,
            Tag::TableCell => {
                let first = out.at_line_start();
                write!(out, "│ ")?;
                // A row that wraps is set in, so that it doesn't read as another row.
                if first {
                    out.hang();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn end_tag<W: Write>(&mut self, tag: TagEnd, out: &mut Wrapper<W>) -> io::Result<()> {
        match tag {
            TagEnd::Heading(level) => {
                let text = std::mem::take(&mut self.heading_buf);
                self.heading_level = None;
                self.render_heading(out, level, &text)?;
            }
            TagEnd::Paragraph => {
                writeln!(out, "\n")?;
            }
            TagEnd::Strong => {
                self.bold = false;
                self.style(out, "22")?;
                if self.italic {
                    self.style(out, "3")?;
                }
            }
            TagEnd::Emphasis => {
                self.italic = false;
                self.style(out, "23")?;
                if self.bold {
                    self.style(out, "1")?;
                }
            }
            TagEnd::Strikethrough => {
                self.style(out, "29")?;
            }
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                self.write_highlighted_code(out)?;
                self.code_block_buf.clear();
                let border_len = border_len(out);
                self.style(out, self.palette.muted)?;
                writeln!(out, "└{}", "─".repeat(border_len))?;
                out.set_preformatted(false);
                self.style(out, "0")?;
                writeln!(out)?;
            }
            TagEnd::BlockQuote(_kind) => {
                out.pop();
                self.style(out, "0")?;
                writeln!(out)?;
            }
            TagEnd::Item => out.pop(),
            TagEnd::List(_ordered) => {
                self.list_stack.pop();
                if self.list_stack.is_empty() {
                    writeln!(out, "\n")?;
                }
            }
            TagEnd::Link => {
                if let Some(url) = self.link_url.take() {
                    if self.heading_level.is_some() {
                        // Headings are written in one go at their end, so this has to wait with the text.
                        self.heading_buf.push_str(" (");
                        self.heading_buf.push_str(&url);
                        self.heading_buf.push(')');
                        return Ok(());
                    }
                    self.style(out, self.palette.muted)?;
                    write!(out, " ({url})")?;
                    self.style(out, "0")?;
                    if self.bold {
                        self.style(out, "1")?;
                    }
                    if self.italic {
                        self.style(out, "3")?;
                    }
                }
            }
            TagEnd::Table => writeln!(out)?,
            TagEnd::TableHead => {
                self.style(out, "22")?;
                writeln!(out, "│")?;
            }
            TagEnd::TableRow => writeln!(out, "│")?,
            _ => {}
        }
        Ok(())
    }

    fn emit_text<W: Write>(&mut self, text: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        if self.heading_level == Some(HeadingLevel::H1) {
            // Uppercased here, not at the end, so that code and URLs in the heading keep their case.
            self.heading_buf.push_str(&text.to_uppercase());
        } else if self.heading_level.is_some() {
            self.heading_buf.push_str(text);
        } else if self.in_code_block {
            self.code_block_buf.push_str(text);
        } else {
            write!(out, "{text}")?;
        }
        Ok(())
    }

    fn write_highlighted_code<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        let lang = self.code_block_lang.take();
        let buf = std::mem::take(&mut self.code_block_buf);

        if !self.options.color {
            for line in buf.lines() {
                writeln!(out, "  {line}")?;
            }
            return Ok(());
        }

        let (syntax_set, theme_set) = &*HIGHLIGHT;

        let syntax = lang
            .as_deref()
            .and_then(|l| syntax_set.find_syntax_by_token(l))
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text());

        let theme = &theme_set.themes[self.palette.syntax];
        let mut h = HighlightLines::new(syntax, theme);

        for line in LinesWithEndings::from(buf.as_str()) {
            let ranges = h.highlight_line(line, syntax_set).map_err(io::Error::other)?;
            let colored = syntect::util::as_24_bit_terminal_escaped(&ranges, false);
            let trimmed = colored.trim_end_matches('\n');
            writeln!(out, "  {trimmed}\x1b[0m")?;
        }
        Ok(())
    }

    fn inline_code<W: Write>(&mut self, code: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        if self.heading_level.is_some() {
            self.heading_buf.push('`');
            self.heading_buf.push_str(code);
            self.heading_buf.push('`');
            return Ok(());
        }
        self.style(out, self.palette.code)?;
        write!(out, "`{code}`")?;
        self.style(out, "0")?;
        if self.bold {
            self.style(out, "1")?;
        }
        if self.italic {
            self.style(out, "3")?;
        }
        Ok(())
    }

    fn horizontal_rule<W: Write>(&self, out: &mut Wrapper<W>) -> io::Result<()> {
        self.style(out, self.palette.muted)?;
        let rule = "─".repeat(out.available().min(80));
        writeln!(out, "\n{rule}\n")?;
        self.style(out, "0")?;
        Ok(())
    }

    fn render_heading<W: Write>(&self, out: &mut Wrapper<W>, level: HeadingLevel, text: &str) -> io::Result<()> {
        let (prefix, underline_char) = match level {
            HeadingLevel::H1 => ("# ", Some('═')),
            HeadingLevel::H2 => ("## ", Some('─')),
            HeadingLevel::H3 => ("### ", None),
            HeadingLevel::H4 => ("#### ", None),
            HeadingLevel::H5 => ("##### ", None),
            HeadingLevel::H6 => ("###### ", None),
        };
        let color = self.palette.headings[level as usize - 1];

        writeln!(out)?;
        self.style(out, color)?;
        self.style(out, "1")?;

        write!(out, "{prefix}")?;
        out.hang();
        writeln!(out, "{text}")?;

        if let Some(ch) = underline_char {
            let width = out.widest();
            writeln!(out, "{}", ch.to_string().repeat(width))?;
        }

        self.style(out, "0")?;
        writeln!(out)?;
        Ok(())
    }
}

/// The length of a code block's border after its corner: 60 columns, or what fits.
fn border_len<W: Write>(out: &Wrapper<W>) -> usize {
    out.available().saturating_sub(1).min(60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wrap::visible_width;

    const WIDTH: usize = 40;
    /// For the wrapping tests.
    const NARROW: usize = 20;

    fn options(width: usize) -> Options {
        Options { color: true, width }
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

    /// `styled` with every `ESC [ … m` removed.
    fn strip(styled: &str) -> String {
        let mut parts = styled.split("\x1b[");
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

    #[test]
    fn a_level_one_heading_is_uppercased_coloured_and_underlined() {
        assert_eq!(lines("# Title"), ["# TITLE", "═══════"]);
        assert!(ansi("# Title").contains("\x1b[38;5;13m\x1b[1m# TITLE"));
    }

    #[test]
    fn lower_headings_keep_their_case_and_only_level_two_is_underlined() {
        assert_eq!(lines("## Sub"), ["## Sub", "──────"]);
        assert_eq!(lines("### Three"), ["### Three"]);
        assert_eq!(lines("###### Six"), ["###### Six"]);
    }

    #[test]
    fn code_and_links_stay_inside_their_heading() {
        assert_eq!(
            lines("### The `--print` [flag](http://x/A)"),
            ["### The `--print` flag (http://x/A)"]
        );
        assert_eq!(
            lines("# Use `--Print` [now](http://x/Path)")[0],
            "# USE `--Print` NOW (http://x/Path)"
        );
    }

    #[test]
    fn inline_styles_are_switched_on_and_off() {
        let out = ansi("a **bold** *slanted* ~~gone~~ `code`");
        assert!(out.contains("\x1b[1mbold\x1b[22m"), "{out:?}");
        assert!(out.contains("\x1b[3mslanted\x1b[23m"), "{out:?}");
        assert!(out.contains("\x1b[9mgone\x1b[29m"), "{out:?}");
        assert!(out.contains("\x1b[38;5;14m`code`\x1b[0m"), "{out:?}");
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

    #[test]
    fn a_code_block_without_a_language_has_a_plain_border() {
        let out = lines("```\n# not a heading\n```");
        assert_eq!(out[0], format!("┌{}", "─".repeat(WIDTH - 1)));
        assert_eq!(out[1], "  # not a heading");
    }

    #[test]
    fn tables_separate_cells_with_bars_and_embolden_the_head() {
        let markdown = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        assert_eq!(lines(markdown), ["│ a│ b│", "│ 1│ 2│"]);
        assert!(ansi(markdown).contains("\x1b[1m│ a"));
    }

    #[test]
    fn links_show_their_address_and_images_their_source() {
        assert_eq!(
            lines("see [the site](https://example.com) now"),
            ["see the site (https://example.com) now"]
        );
        assert!(plain("![alt](pic.png)").contains("[image: pic.png]"));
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
        assert_eq!(narrow("Two lines\nof title\n===")[0], "# TWO LINES OF TITLE");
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
                "\x1b[38;5;14m1; let y = 2;`\x1b[0m"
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
    fn headings_wrap_and_their_rules_match_them() {
        assert_eq!(
            narrow("## A heading too long to fit"),
            ["## A heading too", "   long to fit", "────────────────"]
        );
        assert_eq!(narrow("## 漢字"), ["## 漢字", "───────"]);
    }

    #[test]
    fn a_long_table_row_wraps_set_in() {
        assert_eq!(
            narrow("| name | description |\n|---|---|\n| mdview | renders markdown in a terminal |\n"),
            [
                "│ name│ description│",
                "│ mdview│ renders",
                "  markdown in a",
                "  terminal│"
            ]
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

    #[test]
    fn carriage_returns_end_lines_instead_of_being_shown() {
        assert_eq!(lines("```\r\na\r\nb\rc\r\n```\r\n")[1..4], ["  a", "  b", "  c"]);
    }

    #[test]
    fn without_colour_there_are_no_escapes_and_the_layout_is_the_same() {
        for width in [12, NARROW, 80] {
            for markdown in [EVERYTHING.to_string(), hostile()] {
                let bare = rendered(&markdown, &Options { color: false, width });
                assert!(!bare.contains('\x1b'), "{bare:?}");
                assert_eq!(bare, strip(&ansi_at(&markdown, width)), "{width}");
            }
        }
    }

    #[test]
    fn no_line_is_wider_than_the_width() {
        for width in [12, NARROW, 33, 80] {
            for line in ansi_at(EVERYTHING, width).lines() {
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
}
