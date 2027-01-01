//! Markdown to styled terminal text.

use crossterm::execute;
use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetForegroundColor};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::io::{self, Write};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

type HighlightCtx = (SyntaxSet, ThemeSet);

/// Renders `markdown` to `out` as ANSI-styled text, sizing rules and borders to `width` columns.
pub(crate) fn render(markdown: &str, width: usize, out: &mut impl Write) -> io::Result<()> {
    let opts =
        Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    Renderer::new(width).render(Parser::new_ext(markdown, opts), out)
}

struct Renderer {
    list_stack: Vec<Option<u64>>,
    in_code_block: bool,
    code_block_lang: Option<String>,
    code_block_buf: String,
    blockquote_depth: usize,
    heading_level: Option<HeadingLevel>,
    heading_buf: String,
    link_url: Option<String>,
    term_width: usize,
    bold: bool,
    italic: bool,
    highlight_ctx: Option<Box<HighlightCtx>>,
}

impl Renderer {
    fn new(term_width: usize) -> Self {
        Renderer {
            list_stack: Vec::new(),
            in_code_block: false,
            code_block_lang: None,
            code_block_buf: String::new(),
            blockquote_depth: 0,
            heading_level: None,
            heading_buf: String::new(),
            link_url: None,
            term_width,
            bold: false,
            italic: false,
            highlight_ctx: None,
        }
    }

    fn list_indent(&self) -> String {
        "  ".repeat(self.list_stack.len().saturating_sub(1))
    }

    fn blockquote_prefix(&self) -> String {
        "│ ".repeat(self.blockquote_depth)
    }

    fn render<'a, I, W>(&mut self, parser: I, out: &mut W) -> io::Result<()>
    where
        I: Iterator<Item = Event<'a>>,
        W: Write,
    {
        for event in parser {
            self.handle_event(event, out)?;
        }
        Ok(())
    }

    fn handle_event<W: Write>(&mut self, event: Event, out: &mut W) -> io::Result<()> {
        match event {
            Event::Start(tag) => self.start_tag(tag, out)?,
            Event::End(tag) => self.end_tag(tag, out)?,
            Event::Text(text) => self.emit_text(text.as_ref(), out)?,
            Event::Code(code) => self.inline_code(code.as_ref(), out)?,
            Event::SoftBreak => {
                if self.heading_level.is_none() {
                    write!(out, " ")?;
                }
            }
            Event::HardBreak => {
                writeln!(out)?;
                if self.blockquote_depth > 0 {
                    execute!(out, SetForegroundColor(Color::DarkGrey))?;
                    write!(out, "{}", self.blockquote_prefix())?;
                    execute!(out, ResetColor)?;
                }
            }
            Event::Rule => self.horizontal_rule(out)?,
            Event::TaskListMarker(checked) => {
                write!(out, "{} ", if checked { "☑" } else { "☐" })?;
            }
            Event::Html(html) => write!(out, "{html}")?,
            _ => {}
        }
        Ok(())
    }

    fn start_tag<W: Write>(&mut self, tag: Tag, out: &mut W) -> io::Result<()> {
        match tag {
            Tag::Heading { level, .. } => {
                self.heading_level = Some(level);
                self.heading_buf.clear();
            }
            Tag::Paragraph => {
                if self.blockquote_depth > 0 {
                    execute!(out, SetForegroundColor(Color::DarkGrey))?;
                    write!(out, "{}", self.blockquote_prefix())?;
                    execute!(out, ResetColor)?;
                }
            }
            Tag::Strong => {
                self.bold = true;
                execute!(out, SetAttribute(Attribute::Bold))?;
            }
            Tag::Emphasis => {
                self.italic = true;
                execute!(out, SetAttribute(Attribute::Italic))?;
            }
            Tag::Strikethrough => {
                execute!(out, SetAttribute(Attribute::CrossedOut))?;
            }
            Tag::CodeBlock(kind) => {
                self.in_code_block = true;
                self.code_block_lang = match kind {
                    CodeBlockKind::Fenced(lang) if !lang.is_empty() => Some(lang.to_string()),
                    _ => None,
                };
                self.code_block_buf.clear();
                let border_len = self.term_width.min(60);
                writeln!(out)?;
                execute!(out, SetForegroundColor(Color::DarkGrey))?;
                if let Some(lang) = &self.code_block_lang {
                    let bar = "─".repeat(border_len.saturating_sub(lang.len() + 3));
                    writeln!(out, "┌─ {lang} {bar}")?;
                } else {
                    writeln!(out, "┌{}", "─".repeat(border_len))?;
                }
                execute!(out, ResetColor)?;
            }
            Tag::BlockQuote(_kind) => {
                self.blockquote_depth += 1;
                writeln!(out)?;
            }
            Tag::List(start) => {
                if self.list_stack.is_empty() {
                    writeln!(out)?;
                }
                self.list_stack.push(start);
            }
            Tag::Item => {
                let indent = self.list_indent();
                let bullet = match self.list_stack.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{indent}{n}. ");
                        *n += 1;
                        s
                    }
                    Some(None) => format!("{indent}• "),
                    None => String::new(),
                };
                write!(out, "\n{bullet}")?;
            }
            Tag::Link { dest_url, .. } => {
                self.link_url = Some(dest_url.to_string());
            }
            Tag::Image { dest_url, title, .. } => {
                execute!(out, SetForegroundColor(Color::DarkGrey))?;
                let label = if title.is_empty() {
                    dest_url.as_ref()
                } else {
                    title.as_ref()
                };
                write!(out, "[image: {label}]")?;
                execute!(out, ResetColor)?;
            }
            Tag::Table(_) => writeln!(out)?,
            Tag::TableHead => execute!(out, SetAttribute(Attribute::Bold))?,
            Tag::TableCell => write!(out, "│ ")?,
            _ => {}
        }
        Ok(())
    }

    fn end_tag<W: Write>(&mut self, tag: TagEnd, out: &mut W) -> io::Result<()> {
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
                execute!(out, SetAttribute(Attribute::NormalIntensity))?;
                if self.italic {
                    execute!(out, SetAttribute(Attribute::Italic))?;
                }
            }
            TagEnd::Emphasis => {
                self.italic = false;
                execute!(out, SetAttribute(Attribute::NoItalic))?;
                if self.bold {
                    execute!(out, SetAttribute(Attribute::Bold))?;
                }
            }
            TagEnd::Strikethrough => {
                execute!(out, SetAttribute(Attribute::NotCrossedOut))?;
            }
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                self.write_highlighted_code(out)?;
                self.code_block_buf.clear();
                let border_len = self.term_width.min(60);
                execute!(out, SetForegroundColor(Color::DarkGrey))?;
                writeln!(out, "└{}", "─".repeat(border_len))?;
                execute!(out, ResetColor)?;
                writeln!(out)?;
            }
            TagEnd::BlockQuote(_kind) => {
                self.blockquote_depth -= 1;
                execute!(out, ResetColor)?;
                writeln!(out)?;
            }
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
                    execute!(out, SetForegroundColor(Color::DarkGrey))?;
                    write!(out, " ({url})")?;
                    execute!(out, ResetColor)?;
                    if self.bold {
                        execute!(out, SetAttribute(Attribute::Bold))?;
                    }
                    if self.italic {
                        execute!(out, SetAttribute(Attribute::Italic))?;
                    }
                }
            }
            TagEnd::Table => writeln!(out)?,
            TagEnd::TableHead => {
                execute!(out, SetAttribute(Attribute::NormalIntensity))?;
                writeln!(out, "│")?;
            }
            TagEnd::TableRow => writeln!(out, "│")?,
            _ => {}
        }
        Ok(())
    }

    fn emit_text<W: Write>(&mut self, text: &str, out: &mut W) -> io::Result<()> {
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

    fn write_highlighted_code<W: Write>(&mut self, out: &mut W) -> io::Result<()> {
        let lang = self.code_block_lang.take();
        let buf = std::mem::take(&mut self.code_block_buf);

        // Loaded on the first code block only: it costs far more than the rest of the render.
        let (syntax_set, theme_set) = &**self
            .highlight_ctx
            .get_or_insert_with(|| Box::new((SyntaxSet::load_defaults_newlines(), ThemeSet::load_defaults())));

        let syntax = lang
            .as_deref()
            .and_then(|l| syntax_set.find_syntax_by_token(l))
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text());

        let theme = &theme_set.themes["base16-ocean.dark"];
        let mut h = HighlightLines::new(syntax, theme);

        for line in LinesWithEndings::from(buf.as_str()) {
            let ranges = h.highlight_line(line, syntax_set).map_err(io::Error::other)?;
            let colored = syntect::util::as_24_bit_terminal_escaped(&ranges, false);
            let trimmed = colored.trim_end_matches('\n');
            writeln!(out, "  {trimmed}\x1b[0m")?;
        }
        Ok(())
    }

    fn inline_code<W: Write>(&mut self, code: &str, out: &mut W) -> io::Result<()> {
        if self.heading_level.is_some() {
            self.heading_buf.push('`');
            self.heading_buf.push_str(code);
            self.heading_buf.push('`');
            return Ok(());
        }
        execute!(out, SetForegroundColor(Color::Cyan))?;
        write!(out, "`{code}`")?;
        execute!(out, ResetColor)?;
        if self.bold {
            execute!(out, SetAttribute(Attribute::Bold))?;
        }
        if self.italic {
            execute!(out, SetAttribute(Attribute::Italic))?;
        }
        Ok(())
    }

    fn horizontal_rule<W: Write>(&mut self, out: &mut W) -> io::Result<()> {
        execute!(out, SetForegroundColor(Color::DarkGrey))?;
        writeln!(out, "\n{}\n", "─".repeat(self.term_width.min(80)))?;
        execute!(out, ResetColor)?;
        Ok(())
    }

    fn render_heading<W: Write>(&mut self, out: &mut W, level: HeadingLevel, text: &str) -> io::Result<()> {
        let (color, prefix, underline_char) = match level {
            HeadingLevel::H1 => (Color::Magenta, "# ", Some('═')),
            HeadingLevel::H2 => (Color::Cyan, "## ", Some('─')),
            HeadingLevel::H3 => (Color::Green, "### ", None),
            HeadingLevel::H4 => (Color::Yellow, "#### ", None),
            HeadingLevel::H5 => (Color::Blue, "##### ", None),
            HeadingLevel::H6 => (Color::Grey, "###### ", None),
        };

        writeln!(out)?;
        execute!(out, SetForegroundColor(color), SetAttribute(Attribute::Bold))?;

        writeln!(out, "{prefix}{text}")?;

        if let Some(ch) = underline_char {
            let width = (prefix.len() + text.len()).min(self.term_width);
            writeln!(out, "{}", ch.to_string().repeat(width))?;
        }

        execute!(out, ResetColor, SetAttribute(Attribute::Reset))?;
        writeln!(out)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 40;

    /// The rendered bytes, styling included. Colour is forced on so `NO_COLOR` can't change the result.
    fn ansi(markdown: &str) -> String {
        crossterm::style::force_color_output(true);
        let mut out = Vec::new();
        render(markdown, WIDTH, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// The rendered text with every `ESC [ … m` removed.
    fn plain(markdown: &str) -> String {
        let styled = ansi(markdown);
        let mut parts = styled.split("\x1b[");
        let mut text = parts.next().unwrap_or_default().to_string();
        for part in parts {
            text.push_str(part.split_once('m').map_or(part, |(_, rest)| rest));
        }
        text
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
            ["3. c", "4. d", "  1. inner", "5. e"]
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
        assert_eq!(out[0], format!("┌{}", "─".repeat(WIDTH)));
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
}
