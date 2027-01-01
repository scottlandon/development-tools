//! Markdown to styled terminal text.

use crate::sanitize;
use crate::table::Table;
use crate::theme::{Palette, Theme};
use crate::wrap::{self, LINK_END, Wrapper, clip};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, LinkType, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::ops::Range;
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
    /// Style the output. Without it there are no escape sequences at all, and the headings that only
    /// their style would tell apart are marked with `#`.
    pub(crate) color: bool,
    /// Make links clickable (OSC 8) and leave their addresses out. Only used with `color`.
    pub(crate) links: bool,
    pub(crate) theme: Theme,
    /// The columns to lay out for.
    pub(crate) width: usize,
}

/// A document laid out as lines, for the pager.
#[derive(Default)]
pub(crate) struct Rendered {
    /// Each one sets up its own styling, so any of them can be drawn alone.
    pub(crate) lines: Vec<String>,
    /// In the order they appear.
    pub(crate) headings: Vec<Heading>,
    /// The insides of the code blocks, whose lines are not broken to fit.
    pub(crate) code: Vec<CodeRegion>,
}

/// The lines of one code block.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CodeRegion {
    pub(crate) lines: Range<usize>,
    /// The columns in front of the code itself: quotation bars, list indents and the margin.
    pub(crate) fixed: usize,
}

/// Where things ended up.
#[derive(Default)]
pub(crate) struct Outline {
    pub(crate) headings: Vec<Heading>,
    pub(crate) code: Vec<CodeRegion>,
}

/// A heading, and where it ended up.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Heading {
    /// The index of the line it starts on.
    pub(crate) line: usize,
    /// 1 to 6.
    pub(crate) level: usize,
    /// As it reads on screen, without any `#` marks.
    pub(crate) text: String,
}

/// [`render`] into memory.
pub(crate) fn render_lines(markdown: &str, options: &Options) -> io::Result<Rendered> {
    let mut out = Vec::new();
    let Outline { headings, code } = render(markdown, options, &mut out)?;
    Ok(Rendered {
        lines: String::from_utf8_lossy(&out).lines().map(str::to_owned).collect(),
        headings,
        code,
    })
}

/// Renders `markdown` to `out` as text laid out for `options.width` columns: prose is wrapped,
/// rules and borders are sized to fit, and code is left as it is. Says where things ended up.
pub(crate) fn render(markdown: &str, options: &Options, out: &mut impl Write) -> io::Result<Outline> {
    use pulldown_cmark::Options as Syntax;
    let syntax =
        Syntax::ENABLE_TABLES | Syntax::ENABLE_FOOTNOTES | Syntax::ENABLE_STRIKETHROUGH | Syntax::ENABLE_TASKLISTS;
    // CR and CR LF end lines too; left in, they would be spelled out as `^M`.
    let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let markdown = without_front_matter(&markdown);
    let mut renderer = Renderer::new(*options);
    let quote_bar = renderer.muted("│") + " ";
    let mut out = Wrapper::new(out, options.width, quote_bar);
    // Nothing from the document reaches the renderer without being sanitised.
    renderer.render(Parser::new_ext(markdown, syntax).map(sanitize::event), &mut out)?;
    out.finish()?;
    Ok(renderer.outline)
}

/// The document without the YAML (`---`) or TOML (`+++`) metadata it may open with.
///
/// The parser would take such a block anywhere after a blank line, where it is more likely to be text
/// between two rules, so it is only asked about the very start.
fn without_front_matter(markdown: &str) -> &str {
    use pulldown_cmark::Options as Syntax;
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    if !(markdown.starts_with("---") || markdown.starts_with("+++")) {
        return markdown;
    }
    let syntax = Syntax::ENABLE_YAML_STYLE_METADATA_BLOCKS | Syntax::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    match Parser::new_ext(markdown, syntax).into_offset_iter().next() {
        Some((Event::Start(Tag::MetadataBlock(_)), block)) => &markdown[block.end..],
        _ => markdown,
    }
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
    /// The line its code starts on.
    start: usize,
}

struct Link {
    url: String,
    /// What the terminal is told to open, if the link is clickable.
    target: Option<String>,
    /// The words of the link, to tell whether they already say where it goes.
    text: String,
    /// An image stands in for the words.
    has_image: bool,
    /// An `<address>` may sit in a link's words; only the outer link counts.
    depth: u32,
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
    outline: Outline,
    /// Inline content being collected rather than written, as its block is laid out in one go.
    held: Option<String>,
    table: Option<Table>,
    image: Option<Image>,
    link: Option<Link>,
    /// Numbers the hyperlinks, so that a terminal knows the parts of a wrapped one belong together.
    links_opened: usize,
    // How deeply each inline style is nested.
    bold: u32,
    italic: u32,
    strike: u32,
}

impl Renderer {
    fn new(options: Options) -> Self {
        Renderer {
            options,
            palette: options.theme.palette(),
            blocks: Vec::new(),
            lists: Vec::new(),
            gap: false,
            at_marker: false,
            after_footnote: false,
            code_block: None,
            heading: None,
            outline: Outline::default(),
            held: None,
            table: None,
            image: None,
            link: None,
            links_opened: 0,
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

    /// `text` in the muted colour and no other style: for the lines and bars mdview draws itself.
    fn muted(&self, text: &str) -> String {
        format!("{}{text}{}", self.sgr(self.palette.muted), self.sgr("0"))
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

    /// `text` in a foreground colour, leaving whatever else is in force, such as bold, alone. A
    /// heading keeps its own style throughout.
    fn colored<W: Write>(&mut self, out: &mut Wrapper<W>, color: &str, text: &str) -> io::Result<()> {
        if self.heading.is_some() {
            return self.put(out, text);
        }
        self.style(out, color)?;
        self.put(out, text)?;
        self.style(out, "39")
    }

    /// Whether the text being written is in a block that is bold anyway.
    fn already_bold(&self) -> bool {
        self.heading.is_some() || self.table.as_ref().is_some_and(Table::in_head)
    }

    /// Whether the text being written is in a heading that is slanted anyway.
    fn already_italic(&self) -> bool {
        matches!(self.heading, Some(HeadingLevel::H5 | HeadingLevel::H6))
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
            Event::InlineHtml(html) => self.inline_html(&html, out)?,
            Event::Html(html) => self.html_block(&html, out)?,
            _ => {}
        }
        Ok(())
    }

    /// HTML among the words: `<br>` ends the line, and anything else is shown as it is written.
    fn inline_html<W: Write>(&mut self, html: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        if !is_line_break(html) {
            // A tag may run over two lines, which is not a break in the text.
            return self.colored(out, self.palette.muted, &html.replace('\n', " "));
        }
        if self.held.is_some() {
            return self.put(out, " ");
        }
        writeln!(out)?;
        out.trim_next_line();
        Ok(())
    }

    /// A line or more of a block of HTML, shown as it is written.
    fn html_block<W: Write>(&mut self, html: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        for line in html.split_inclusive('\n') {
            let text = line.trim_end_matches('\n');
            if !text.is_empty() {
                self.colored(out, self.palette.muted, text)?;
            }
            if line.ends_with('\n') {
                self.put(out, "\n")?;
            }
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
            // The block is started at the end, once it is known that there is something in it.
            Tag::Heading { level, .. } => {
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
                if self.italic == 1 && !self.already_italic() {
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
            Tag::FootnoteDefinition(label) => self.start_footnote(&label, out)?,
            Tag::Link {
                link_type, dest_url, ..
            } => self.start_link(out, link_type, &dest_url)?,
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

    fn start_footnote<W: Write>(&mut self, label: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        if self.after_footnote && self.gap {
            out.break_line()?;
            self.gap = false;
        } else {
            self.start_block(out)?;
        }
        let marker = format!("[^{label}]:");
        // A short label stays put while its text wraps beside it; a long one wraps too.
        let hangs = marker.width() < out.available() / 2;
        self.colored(out, self.palette.muted, &marker)?;
        self.put(out, " ")?;
        let column = if hangs { out.hang() } else { 4 };
        out.push_indent(column);
        self.blocks.push(Block::Footnote);
        self.at_marker = true;
        Ok(())
    }

    fn end_tag<W: Write>(&mut self, tag: TagEnd, out: &mut Wrapper<W>) -> io::Result<()> {
        match tag {
            TagEnd::Heading(level) => {
                let text = self.held.take().unwrap_or_default();
                self.heading = None;
                self.render_heading(out, level, &text)?;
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
                if self.italic == 0 && !self.already_italic() {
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
            TagEnd::Link => self.end_link(out)?,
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

    /// Where a clickable link would go, if it is to be one: only with the option on, and only to
    /// the web or a mail address. Relative paths and other schemes stay as text.
    fn target(&self, link_type: LinkType, url: &str) -> Option<String> {
        if !(self.options.links && self.options.color) {
            return None;
        }
        let url = match link_type {
            LinkType::Email => Cow::Owned(format!("mailto:{url}")),
            _ => Cow::Borrowed(url),
        };
        hyperlink_target(&url)
    }

    fn start_link<W: Write>(&mut self, out: &mut Wrapper<W>, link_type: LinkType, url: &str) -> io::Result<()> {
        // Hyperlinks can't be nested: ending the inner one would end both.
        if let Some(link) = &mut self.link {
            link.depth += 1;
            return Ok(());
        }
        let target = self.target(link_type, url);
        if let Some(target) = &target {
            self.open_link(out, target)?;
        }
        self.link = Some(Link {
            url: url.to_string(),
            target,
            text: String::new(),
            has_image: false,
            depth: 0,
        });
        Ok(())
    }

    fn open_link<W: Write>(&mut self, out: &mut Wrapper<W>, target: &str) -> io::Result<()> {
        self.links_opened += 1;
        let escape = format!("\x1b]8;id=md{};{target}\x1b\\", self.links_opened);
        self.put(out, &escape)?;
        self.style(out, "4")
    }

    fn close_link<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        self.style(out, "24")?;
        self.put(out, LINK_END)
    }

    fn end_link<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        if let Some(link) = &mut self.link
            && link.depth > 0
        {
            link.depth -= 1;
            return Ok(());
        }
        let Some(link) = self.link.take() else { return Ok(()) };
        let says_where = link.text == link.url;
        let show_address = if link.target.is_some() {
            // Nothing to click on otherwise.
            if link.text.is_empty() && !link.has_image {
                self.put(out, &link.url)?;
            }
            self.close_link(out)?;
            // Words that look like an address, but not this one, would mislead.
            !says_where && (link.text.contains("://") || link.text.starts_with("www."))
        } else {
            !says_where
        };
        if show_address {
            self.address(out, &link.url)?;
        }
        Ok(())
    }

    /// An address in brackets, after what it belongs to.
    fn address<W: Write>(&mut self, out: &mut Wrapper<W>, url: &str) -> io::Result<()> {
        self.colored(out, self.palette.muted, &format!(" ({url})"))
    }

    /// Everything inside an image is its alternative text, which only goes in its label.
    fn image_event<W: Write>(&mut self, event: &Event, out: &mut Wrapper<W>) -> io::Result<()> {
        let Some(image) = &mut self.image else { return Ok(()) };
        match event {
            Event::Text(text) | Event::Code(text) => image.alt.push_str(text),
            Event::SoftBreak | Event::HardBreak => image.alt.push(' '),
            Event::InlineHtml(html) if is_line_break(html) => image.alt.push(' '),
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
        let label_text = format!("[image: {label}]");
        // Inside a link, it is the link's address that matters.
        if let Some(link) = &mut self.link {
            link.has_image = true;
            return self.colored(out, self.palette.muted, &label_text);
        }
        if let Some(target) = self.target(LinkType::Inline, &image.url) {
            self.open_link(out, &target)?;
            self.colored(out, self.palette.muted, &label_text)?;
            return self.close_link(out);
        }
        self.colored(out, self.palette.muted, &label_text)?;
        if label != image.url {
            self.address(out, &image.url)?;
        }
        Ok(())
    }

    fn text<W: Write>(&mut self, text: &str, out: &mut Wrapper<W>) -> io::Result<()> {
        if let Some(link) = &mut self.link {
            link.text.push_str(text);
        }
        if let Some(code) = &mut self.code_block {
            code.text.push_str(text);
            Ok(())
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
        // The label is cut to fit; in a very narrow terminal it is left off altogether.
        let label = lang.as_deref().filter(|_| border_len > 3);
        let top = match label {
            Some(lang) => {
                let lang = clip(lang, border_len - 3);
                let bar = "─".repeat(border_len.saturating_sub(lang.width() + 3));
                format!("┌─ {lang} {bar}")
            }
            None => format!("┌{}", "─".repeat(border_len)),
        };
        writeln!(out, "{}", self.muted(&top))?;
        self.code_block = Some(CodeBlock {
            lang,
            text: String::new(),
            start: out.line_number(),
        });
        Ok(())
    }

    fn end_code_block<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        if let Some(code) = self.code_block.take() {
            self.write_code(out, &code)?;
            self.outline.code.push(CodeRegion {
                lines: code.start..out.line_number(),
                // The margin is the two spaces `write_code` puts in front.
                fixed: out.prefix_width() + 2,
            });
        }
        let bottom = format!("└{}", "─".repeat(border_len(out)));
        writeln!(out, "{}", self.muted(&bottom))?;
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
        if let Some(link) = &mut self.link {
            link.text.push_str(code);
        }
        self.colored(out, self.palette.code, &format!("`{code}`"))
    }

    fn horizontal_rule<W: Write>(&mut self, out: &mut Wrapper<W>) -> io::Result<()> {
        self.start_block(out)?;
        let rule = "─".repeat(out.available().min(80));
        writeln!(out, "{}", self.muted(&rule))?;
        self.gap = true;
        Ok(())
    }

    /// A heading as a block of its own: its words, styled by level, with a rule under the first two.
    /// An empty one is left out, as there would be nothing to see.
    fn render_heading<W: Write>(&mut self, out: &mut Wrapper<W>, level: HeadingLevel, text: &str) -> io::Result<()> {
        let shown = wrap::plain(text).trim().to_string();
        if shown.is_empty() {
            return Ok(());
        }
        self.start_block(out)?;
        let level = level as usize;
        self.outline.headings.push(Heading {
            line: out.line_number(),
            level,
            text: shown,
        });

        write!(out, "{}", self.sgr(self.palette.headings[level - 1]))?;
        // Without styles, nothing else would set these levels apart from the text around them.
        if level > 2 && !self.options.color {
            write!(out, "{} ", "#".repeat(level))?;
            out.hang();
        }
        write!(out, "{text}")?;

        if let Some(rule) = ["═", "─"].get(level - 1) {
            writeln!(out)?;
            let width = out.widest();
            write!(out, "{}", rule.repeat(width))?;
        }

        writeln!(out, "{}", self.sgr("0"))?;
        self.end_block(out)
    }
}

/// Whether `html` is a `<br>` tag, closed or not.
fn is_line_break(html: &str) -> bool {
    html.strip_prefix('<')
        .and_then(|h| h.strip_suffix('>'))
        .is_some_and(|tag| {
            tag.strip_suffix('/')
                .unwrap_or(tag)
                .trim_end()
                .eq_ignore_ascii_case("br")
        })
}

/// `url` as it goes in a hyperlink, or nothing if it shouldn't be clickable.
fn hyperlink_target(url: &str) -> Option<String> {
    /// Terminals give up on longer ones, which would lose the address.
    const LONGEST: usize = 2000;

    let (scheme, _) = url.split_once(':')?;
    if !["http", "https", "mailto"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return None;
    }
    // Only printable ASCII may appear, so that nothing can end the sequence early.
    let mut target = String::with_capacity(url.len());
    for byte in url.bytes() {
        if byte.is_ascii_graphic() {
            target.push(char::from(byte));
        } else {
            // Writing to a string cannot fail.
            _ = write!(target, "%{byte:02X}");
        }
    }
    (target.len() <= LONGEST).then_some(target)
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
    fn headings_wrap_and_their_rules_match_them() {
        assert_eq!(
            narrow("## A heading too long to fit"),
            ["A heading too long", "to fit", "──────────────────"]
        );
        assert_eq!(narrow("## 漢字"), ["漢字", "────"]);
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
}
