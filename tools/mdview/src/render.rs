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
use std::time::{Duration, Instant};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;
use unicode_width::UnicodeWidthStr;

/// Loaded on the first code block only, as it costs far more than the rest of a render, and then
/// kept, because the pager renders again whenever the terminal changes width.
static HIGHLIGHT: LazyLock<(SyntaxSet, ThemeSet)> =
    LazyLock::new(|| (SyntaxSet::load_defaults_newlines(), ThemeSet::load_defaults()));

/// The longest line of code, in bytes, that is highlighted. The highlighter's regular expressions can
/// take time that grows with the square of a line's length: 160 kB of `a.a.a.` on one line of an `r`
/// block is nine seconds, and 400 kB minutes, with the pager deaf to its keys meanwhile. Code
/// written by hand stays well under this; what goes over is minified or generated, where colour
/// helps least.
const HIGHLIGHT_LINE_MAX: usize = 2048;

/// How long one document's highlighting may take before the rest of its code is left plain.
///
/// It is the clock that is counted and not the text, though that makes what is coloured depend on
/// the machine, because no count of bytes bounds the time: lines short enough to pass
/// [`HIGHLIGHT_LINE_MAX`] can each take a second in some languages, and the more of them there have
/// been the longer the next takes. It is looked at between lines. Thousands of lines of ordinary
/// code take a fraction of this.
///
/// A build without optimisation is some thirty times slower and is given that much longer, so
/// that it highlights what a release does; its tests compare what it prints.
const HIGHLIGHT_TIME: Duration = Duration::from_secs(if cfg!(debug_assertions) { 30 } else { 1 });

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
    render_within(markdown, options, HIGHLIGHT_TIME, out)
}

/// [`render`], with `highlight_time` to spend on highlighting code.
fn render_within(
    markdown: &str,
    options: &Options,
    highlight_time: Duration,
    out: &mut impl Write,
) -> io::Result<Outline> {
    use pulldown_cmark::Options as Syntax;
    let syntax =
        Syntax::ENABLE_TABLES | Syntax::ENABLE_FOOTNOTES | Syntax::ENABLE_STRIKETHROUGH | Syntax::ENABLE_TASKLISTS;
    // CR and CR LF end lines too; left in, they would be spelled out as `^M`.
    let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let markdown = without_front_matter(&markdown);
    let mut renderer = Renderer::new(*options, highlight_time);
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
    /// How much longer highlighting may take: what is left of [`HIGHLIGHT_TIME`].
    highlight_time: Duration,
    // How deeply each inline style is nested.
    bold: u32,
    italic: u32,
    strike: u32,
}

impl Renderer {
    fn new(options: Options, highlight_time: Duration) -> Self {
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
            highlight_time,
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
            !says_where && misleads(&link.text, &link.url)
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

    fn write_code<W: Write>(&mut self, out: &mut Wrapper<W>, code: &CodeBlock) -> io::Result<()> {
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
        // What a line that isn't highlighted is written in: the theme's colour for plain text.
        let plain = syntect::highlighting::Style {
            foreground: theme.settings.foreground.unwrap_or(syntect::highlighting::Color::WHITE),
            ..syntect::highlighting::Style::default()
        };

        for line in LinesWithEndings::from(code.text.as_str()) {
            // Too long a line is passed over, and the highlighter carries on after it as best it
            // can. Running out of time, or an error, ends highlighting for good.
            let highlighted = if line.len() > HIGHLIGHT_LINE_MAX || self.highlight_time.is_zero() {
                None
            } else {
                let started = Instant::now();
                let ranges = h.highlight_line(line, syntax_set).ok();
                self.highlight_time = match &ranges {
                    Some(_) => self.highlight_time.saturating_sub(started.elapsed()),
                    None => Duration::ZERO,
                };
                ranges
            };
            let ranges = highlighted.unwrap_or_else(|| vec![(plain, line)]);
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

/// Whether a link's `words` could be taken for an address other than `url`, where it really goes.
///
/// They could if they are written as one: with a scheme, or starting `www.`, or as a single word
/// with a dot inside it, like `example.com/login`. Then only words that name the very host the
/// link goes to are let be, and not even those if they have a scheme or `www.`, since then they
/// spell out a whole address that isn't this one. Anything but ASCII in such words misleads too:
/// there is no telling `exаmple.com` with a Cyrillic `а` from the real thing by looking.
fn misleads(words: &str, url: &str) -> bool {
    let words = fold(words);
    let words = words.trim();
    if words.contains("://")
        || words.starts_with("www.")
        || scheme(words).is_some_and(|(_, rest)| rest.starts_with('/'))
    {
        return true;
    }
    let dotted = words
        .split('.')
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| pair[0].ends_with(char::is_alphanumeric) && pair[1].starts_with(char::is_alphanumeric));
    let one_word = !words.contains(char::is_whitespace);
    one_word && dotted && (!words.is_ascii() || host(words) != host(&fold(url)))
}

/// `text` in lower case, with the look-alikes of the characters that give an address its shape
/// turned into them: the colons, slashes and full stops of other scripts and of mathematics.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '∶' | '꞉' | '﹕' | '：' | 'ː' | '։' | '׃' | '︰' => ':',
            '⁄' | '∕' | '／' | '⧸' | '\\' => '/',
            '。' | '．' | '｡' | '․' => '.',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// The scheme `address` starts with and what follows its colon, if it has one. `localhost:8080`
/// hasn't: that is a port.
fn scheme(address: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = address.split_once(':')?;
    let named = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    let port = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let is_port = !port.is_empty() && port.chars().all(|c| c.is_ascii_digit());
    (named && !is_port).then_some((scheme, rest))
}

/// The host that `address`, already folded, names, without any `www.`: what is left of
/// `https://user@www.example.com:8080/path` is `example.com`.
fn host(address: &str) -> &str {
    let rest = scheme(address).map_or(address, |(_, rest)| rest);
    let authority = rest
        .trim_start_matches('/')
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    let host = host.trim_end_matches('.');
    host.strip_prefix("www.").unwrap_or(host)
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
mod tests;
