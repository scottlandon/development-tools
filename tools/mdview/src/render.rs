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
