//! Markdown to styled terminal text.

use crate::sanitize;
use crate::table::Table;
use crate::theme::{self, Palette};
use crate::wrap::Wrapper;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};
use std::borrow::Cow;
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

/// A block that other blocks can be inside.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Quote,
    Item,
    Footnote,
}

struct List {
    /// The number of the next item, for an ordered list.
    next: Option<u64>,
    items: usize,
    /// Whether its items are paragraphs, which get a blank line between them.
    loose: bool,
}

struct CodeBlock {
    lang: Option<String>,
    text: String,
}

struct Image {
    url: String,
    title: String,
    alt: String,
    /// Images can be nested in one another's alternative text; only the outermost is shown.
    depth: u32,
}

struct Renderer {
    options: Options,
    palette: &'static Palette,
    blocks: Vec<Block>,
    lists: Vec<List>,
    /// A blank line is owed before the next block.
    gap: bool,
    /// Nothing has followed the last bullet or footnote label yet, so a paragraph goes beside it.
    at_marker: bool,
    /// The last block was a footnote definition; those are kept together.
    after_footnote: bool,
    code_block: Option<CodeBlock>,
    heading: Option<HeadingLevel>,
    /// Inline content being collected rather than written, as its block is laid out in one go.
    held: Option<String>,
    table: Option<Table>,
    image: Option<Image>,
    link_url: Option<String>,
    // How deeply each inline style is nested.
    bold: u32,
    italic: u32,
    strike: u32,
}

impl Renderer {
    fn new(options: Options) -> Self {
        Renderer {
            options,
            palette: &theme::DARK,
            blocks: Vec::new(),
            lists: Vec::new(),
            gap: false,
            at_marker: false,
            after_footnote: false,
            code_block: None,
            heading: None,
            held: None,
            table: None,
            image: None,
            link_url: None,
            bold: 0,
            italic: 0,
            strike: 0,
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

    /// Writes inline content, or holds on to it if its block isn't laid out yet.
    fn put<W: Write>(&mut self, out: &mut Wrapper<W>, text: &str) -> io::Result<()> {
        // A table cell is one line, and its width must not depend on where it ends up.
        let text = if self.table.is_some() && text.contains(['\n', '\t']) {
            Cow::Owned(text.replace(['\n', '\t'], " "))
        } else {
            Cow::Borrowed(text)
        };
        match &mut self.held {
            Some(held) => held.push_str(&text),
            None => out.write_all(text.as_bytes())?,
        }
        Ok(())
    }

    fn style<W: Write>(&mut self, out: &mut Wrapper<W>, parameters: &str) -> io::Result<()> {
        let escape = self.sgr(parameters);
        self.put(out, &escape)
    }

    /// `text` in a foreground colour, leaving whatever else is in force, such as bold, alone.
    fn colored<W: Write>(&mut self, out: &mut Wrapper<W>, color: &str, text: &str) -> io::Result<()> {
        self.style(out, color)?;
        self.put(out, text)?;
        self.style(out, "39")
    }

    /// Whether the text being written is in a block that is bold anyway.
    fn already_bold(&self) -> bool {
        self.heading.is_some() || self.table.as_ref().is_some_and(Table::in_head)
    }

    /// Ends the current line and leaves the blank one that separates blocks. The items of a tight
    /// list have none inside them.
    fn start_block<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        out.break_line()?;
        let tight = self.blocks.last() == Some(&Block::Item) && self.lists.last().is_some_and(|l| !l.loose);
        if self.gap && !tight {
            out.blank_line()?;
        }
        self.gap = false;
        self.at_marker = false;
        self.after_footnote = false;
        Ok(())
    }

    fn end_block<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        out.break_line()?;
        self.gap = true;
        Ok(())
    }

    fn render<'a, I, W>(&mut self, parser: I, out: &mut Wrapper<W>) -> io::Result<()>
    where
        I: Iterator<Item = Event<'a>>,
        W: Write,
    {
        for event in parser {
            if self.image.is_some() {
                self.image_event(&event, out)?;
            } else {
                self.handle_event(event, out)?;
            }
        }
        Ok(())
    }

    fn handle_event<W: Write>(&mut self, event: Event, out: &mut Wrapper<W>) -> io::Result<()> {
        match event {
            Event::Start(tag) => self.start_tag(tag, out)?,
            Event::End(tag) => self.end_tag(tag, out)?,
            Event::Text(text) => self.text(&text, out)?,
            Event::Code(code) => self.inline_code(&code, out)?,
            Event::SoftBreak => self.text(" ", out)?,
            // Held text is laid out by its block, so a break inside it can only be a space.
            Event::HardBreak if self.held.is_some() => self.put(out, " ")?,
            Event::HardBreak => writeln!(out)?,
            Event::Rule => self.horizontal_rule(out)?,
            Event::TaskListMarker(checked) => {
                self.put(out, if checked { "☑ " } else { "☐ " })?;
                // Wrapped text lines up after the box, not under it.
                let column = out.hang();
                out.set_indent(column);
            }
            Event::FootnoteReference(label) => {
                self.colored(out, self.palette.muted, &format!("[^{label}]"))?;
            }
            Event::Html(html) => self.put(out, &html)?,
            _ => {}
        }
        Ok(())
    }

    fn start_tag<W: Write>(&mut self, tag: Tag, out: &mut Wrapper<W>) -> io::Result<()> {
        match tag {
            Tag::Paragraph => {
                if self.blocks.last() == Some(&Block::Item)
                    && let Some(list) = self.lists.last_mut()
                {
                    list.loose = true;
                }
                if self.at_marker {
                    self.at_marker = false;
                } else {
                    self.start_block(out)?;
                }
            }
            Tag::Heading { level, .. } => {
                self.start_block(out)?;
                self.heading = Some(level);
                self.held = Some(String::new());
            }
            Tag::Strong => {
                self.bold += 1;
                if self.bold == 1 && !self.already_bold() {
                    self.style(out, "1")?;
                }
            }
            Tag::Emphasis => {
                self.italic += 1;
                if self.italic == 1 {
                    self.style(out, "3")?;
                }
            }
            Tag::Strikethrough => {
                self.strike += 1;
                if self.strike == 1 {
                    self.style(out, "9")?;
                }
            }
            Tag::CodeBlock(kind) => self.start_code_block(kind, out)?,
            Tag::HtmlBlock => self.start_block(out)?,
            Tag::Table(aligns) => {
                self.start_block(out)?;
                self.table = Some(Table::new(aligns));
            }
            Tag::BlockQuote(_kind) => {
                self.start_block(out)?;
                out.push_quote();
                self.blocks.push(Block::Quote);
            }
            Tag::List(start) => {
                self.start_block(out)?;
                self.lists.push(List {
                    next: start,
                    items: 0,
                    loose: false,
                });
            }
            Tag::Item => self.start_item(out)?,
            Tag::FootnoteDefinition(label) => {
                if self.after_footnote && self.gap {
                    out.break_line()?;
                    self.gap = false;
                } else {
                    self.start_block(out)?;
                }
                self.colored(out, self.palette.muted, &format!("[^{label}]:"))?;
                self.put(out, " ")?;
                let column = out.hang();
                out.push_indent(column);
                self.blocks.push(Block::Footnote);
                self.at_marker = true;
            }
            Tag::Link { dest_url, .. } => {
                self.link_url = Some(dest_url.to_string());
            }
            Tag::Image { dest_url, title, .. } => {
                self.image = Some(Image {
                    url: dest_url.to_string(),
                    title: title.to_string(),
                    alt: String::new(),
                    depth: 0,
                });
            }
            Tag::TableCell => self.held = Some(String::new()),
            _ => {}
        }
        Ok(())
    }

    fn start_item<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        out.break_line()?;
        let mut bullet = String::new();
        if let Some(list) = self.lists.last_mut() {
            if list.items > 0 && list.loose {
                out.blank_line()?;
            }
            list.items += 1;
            bullet = match &mut list.next {
                Some(n) => {
                    *n += 1;
                    format!("{}. ", *n - 1)
                }
                None => "• ".to_string(),
            };
        }
        self.gap = false;
        self.after_footnote = false;
        self.put(out, &bullet)?;
        // Everything else in the item, nested lists included, lines up after the bullet.
        let column = out.hang();
        out.push_indent(column);
        self.blocks.push(Block::Item);
        self.at_marker = true;
        Ok(())
    }

    fn end_tag<W: Write>(&mut self, tag: TagEnd, out: &mut Wrapper<W>) -> io::Result<()> {
        match tag {
            TagEnd::Heading(level) => {
                let text = self.held.take().unwrap_or_default();
                self.heading = None;
                self.render_heading(out, level, &text)?;
                self.end_block(out)?;
            }
            TagEnd::Paragraph | TagEnd::HtmlBlock => self.end_block(out)?,
            TagEnd::Table => self.end_table(out)?,
            TagEnd::TableCell => {
                if let (Some(table), Some(cell)) = (&mut self.table, self.held.take()) {
                    table.push_cell(cell);
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.end_row();
                }
            }
            TagEnd::Strong => {
                self.bold = self.bold.saturating_sub(1);
                if self.bold == 0 && !self.already_bold() {
                    self.style(out, "22")?;
                }
            }
            TagEnd::Emphasis => {
                self.italic = self.italic.saturating_sub(1);
                if self.italic == 0 {
                    self.style(out, "23")?;
                }
            }
            TagEnd::Strikethrough => {
                self.strike = self.strike.saturating_sub(1);
                if self.strike == 0 {
                    self.style(out, "29")?;
                }
            }
            TagEnd::CodeBlock => self.end_code_block(out)?,
            TagEnd::BlockQuote(_) => {
                self.end_block(out)?;
                self.blocks.pop();
                out.pop();
            }
            TagEnd::Item => {
                out.break_line()?;
                self.blocks.pop();
                self.at_marker = false;
                out.pop();
            }
            TagEnd::FootnoteDefinition => {
                self.end_block(out)?;
                self.blocks.pop();
                out.pop();
                self.after_footnote = true;
            }
            TagEnd::List(_) => {
                self.lists.pop();
                self.end_block(out)?;
            }
            TagEnd::Link => {
                if let Some(url) = self.link_url.take() {
                    self.address(out, &url)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn end_table<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        if let Some(table) = self.table.take() {
            let border = (self.sgr(self.palette.muted), self.sgr("0"));
            let head = (self.sgr("1"), self.sgr("22"));
            let lines = table.lay_out(out.available(), &border, &head);
            // Already fitted to the width, so there is nothing for the wrapper to break.
            out.set_preformatted(true);
            for line in lines {
                writeln!(out, "{line}")?;
            }
            out.set_preformatted(false);
        }
        self.gap = true;
        Ok(())
    }

    /// An address in brackets, after what it belongs to.
    fn address<W: Write>(&mut self, out: &mut Wrapper<W>, url: &str) -> io::Result<()> {
        let text = format!(" ({url})");
        // A heading keeps its own colour.
        if self.heading.is_some() {
            self.put(out, &text)
        } else {
            self.colored(out, self.palette.muted, &text)
        }
    }

    /// Everything inside an image is its alternative text, which only goes in its label.
    fn image_event<W: Write>(&mut self, event: &Event, out: &mut Wrapper<W>) -> io::Result<()> {
        let Some(image) = &mut self.image else { return Ok(()) };
        match event {
            Event::Text(text) | Event::Code(text) => image.alt.push_str(text),
            Event::SoftBreak | Event::HardBreak => image.alt.push(' '),
            Event::Start(Tag::Image { .. }) => image.depth += 1,
            Event::End(TagEnd::Image) if image.depth > 0 => image.depth -= 1,
            Event::End(TagEnd::Image) => {
                if let Some(image) = self.image.take() {
                    self.show_image(out, &image)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn show_image<W: Write>(&mut self, out: &mut Wrapper<W>, image: &Image) -> io::Result<()> {
        let label = [&image.alt, &image.title, &image.url]
            .into_iter()
            .find(|s| !s.is_empty())
            .map_or("", String::as_str);
        self.colored(out, self.palette.muted, &format!("[image: {label}]"))?;
        // Inside a link, it is the link's address that matters.
        if self.link_url.is_none() && label != image.url {
            self.address(out, &image.url)?;
        }
        Ok(())
    }

    fn text<W: Write>(&mut self, text: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        if let Some(code) = &mut self.code_block {
            code.text.push_str(text);
            Ok(())
        } else if self.heading == Some(HeadingLevel::H1) {
            // Uppercased here, not at the end, so that code and URLs in the heading keep their case.
            self.put(out, &text.to_uppercase())
        } else {
            self.put(out, text)
        }
    }

    fn start_code_block<W: Write>(&mut self, kind: CodeBlockKind, out: &mut Wrapper<W>) -> io::Result<()> {
        self.start_block(out)?;
        let lang = match kind {
            CodeBlockKind::Fenced(lang) if !lang.is_empty() => Some(lang.to_string()),
            _ => None,
        };
        out.set_preformatted(true);
        let border_len = border_len(out);
        let top = match &lang {
            Some(lang) => format!("┌─ {lang} {}", "─".repeat(border_len.saturating_sub(lang.width() + 3))),
            None => format!("┌{}", "─".repeat(border_len)),
        };
        writeln!(out, "{}{top}{}", self.sgr(self.palette.muted), self.sgr("0"))?;
        self.code_block = Some(CodeBlock {
            lang,
            text: String::new(),
        });
        Ok(())
    }

    fn end_code_block<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        if let Some(code) = self.code_block.take() {
            self.write_code(out, &code)?;
        }
        let bottom = "─".repeat(border_len(out));
        writeln!(out, "{}└{bottom}{}", self.sgr(self.palette.muted), self.sgr("0"))?;
        out.set_preformatted(false);
        self.gap = true;
        Ok(())
    }

    fn write_code<W: Write>(&self, out: &mut Wrapper<W>, code: &CodeBlock) -> io::Result<()> {
        if !self.options.color {
            for line in code.text.lines() {
                writeln!(out, "  {line}")?;
            }
            return Ok(());
        }

        let (syntax_set, theme_set) = &*HIGHLIGHT;

        let syntax = code
            .lang
            .as_deref()
            .and_then(|l| syntax_set.find_syntax_by_token(l))
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text());

        let theme = &theme_set.themes[self.palette.syntax];
        let mut h = HighlightLines::new(syntax, theme);

        for line in LinesWithEndings::from(code.text.as_str()) {
            let ranges = h.highlight_line(line, syntax_set).map_err(io::Error::other)?;
            let colored = syntect::util::as_24_bit_terminal_escaped(&ranges, false);
            let trimmed = colored.trim_end_matches('\n');
            writeln!(out, "  {trimmed}\x1b[0m")?;
        }
        Ok(())
    }

    fn inline_code<W: Write>(&mut self, code: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        let text = format!("`{code}`");
        if self.heading.is_some() {
            self.put(out, &text)
        } else {
            self.colored(out, self.palette.code, &text)
        }
    }

    fn horizontal_rule<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        self.start_block(out)?;
        let rule = "─".repeat(out.available().min(80));
        writeln!(out, "{}{rule}{}", self.sgr(self.palette.muted), self.sgr("0"))?;
        self.gap = true;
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

        write!(out, "{}{}{prefix}", self.sgr(color), self.sgr("1"))?;
        out.hang();
        write!(out, "{text}")?;

        if let Some(ch) = underline_char {
            writeln!(out)?;
            let width = out.widest();
            write!(out, "{}", ch.to_string().repeat(width))?;
        }

        writeln!(out, "{}", self.sgr("0"))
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
        let markdown =
            "| **H** | b |\n|---|---|\n| **bo** *it* ~~s~~ `c` | [l](http://x) |\n| one\ttab &#10; nl | y |\n";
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
    fn links_show_their_address_and_images_their_source() {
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
    fn headings_wrap_and_their_rules_match_them() {
        assert_eq!(
            narrow("## A heading too long to fit"),
            ["## A heading too", "   long to fit", "────────────────"]
        );
        assert_eq!(narrow("## 漢字"), ["## 漢字", "───────"]);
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
