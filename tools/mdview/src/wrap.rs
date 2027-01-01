//! Line layout for styled terminal text: wrapping, block prefixes and cutting to width.
//!
//! [`Wrapper`] sits between the renderer and its output. The renderer writes text and escape
//! sequences as if the screen were endlessly wide; each finished line is then broken to fit, and
//! every line that comes out sets up its own styling, so the pager can draw any one of them alone.

use std::borrow::Cow;
use std::io::{self, Write};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const RESET: &str = "\x1b[0m";
const TAB_STOP: usize = 8;

#[derive(Clone, Copy)]
enum Token<'a> {
    /// An escape sequence, which takes no room on screen.
    Escape(&'a str),
    /// A space or tab: somewhere a line may be broken.
    Space(&'a str),
    /// One grapheme and the number of columns it occupies.
    Glyph(&'a str, usize),
}

fn tokens(mut text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    while !text.is_empty() {
        if text.starts_with('\x1b') {
            let (escape, rest) = text.split_at(escape_len(text));
            out.push(Token::Escape(escape));
            text = rest;
            continue;
        }
        let (plain, rest) = text.split_at(text.find('\x1b').unwrap_or(text.len()));
        out.extend(plain.graphemes(true).map(|g| match g {
            " " | "\t" => Token::Space(g),
            _ if g.starts_with(char::is_control) => Token::Glyph(g, 0),
            _ => Token::Glyph(g, g.width()),
        }));
        text = rest;
    }
    out
}

/// Bytes taken by the escape sequence at the start of `text`.
fn escape_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let end = match bytes.get(1) {
        // CSI: parameters, then one final byte.
        Some(b'[') => bytes
            .iter()
            .skip(2)
            .position(|b| (0x40..=0x7e).contains(b))
            .map(|i| i + 3),
        // OSC (hyperlinks, titles): ends at BEL or ESC \.
        Some(b']') => (2..bytes.len()).find_map(|i| match bytes[i] {
            0x07 => Some(i + 1),
            b'\\' if bytes[i - 1] == 0x1b => Some(i + 1),
            _ => None,
        }),
        _ => return 1 + text[1..].chars().next().map_or(0, char::len_utf8),
    };
    end.unwrap_or(text.len())
}

/// Wide characters (CJK, emoji) can be broken between without a space, except before punctuation.
fn can_break_between(left_width: usize, right: &str, right_width: usize) -> bool {
    let closes =
        right.starts_with(|c: char| c.is_ascii_punctuation() || "、。，．：；！？）］｝」』】〉》".contains(c));
    (left_width > 1 || right_width > 1) && !closes
}

/// The index just past the word that starts at `start`, including any escapes that trail it.
fn word_end(tokens: &[Token], start: usize) -> usize {
    let mut left_width = 0;
    for (i, token) in tokens.iter().enumerate().skip(start) {
        match *token {
            Token::Escape(_) => {}
            Token::Space(_) => return i,
            Token::Glyph(g, width) => {
                if i > start && can_break_between(left_width, g, width) {
                    return i;
                }
                left_width = width;
            }
        }
    }
    tokens.len()
}

/// Ends a hyperlink (OSC 8).
pub(crate) const LINK_END: &str = "\x1b]8;;\x1b\\";

/// The styling in force at some point in the output.
#[derive(Default)]
struct Style {
    /// The escape that set each attribute, in order.
    attributes: Vec<(u16, String)>,
    /// The escape that opened the hyperlink we are inside.
    link: Option<String>,
}

impl Style {
    const FOREGROUND: u16 = 38;
    const BACKGROUND: u16 = 48;

    /// Follows an SGR sequence (`ESC [ … m`) or a hyperlink (`ESC ] 8 ; … ; URI ST`); anything else
    /// leaves the style alone.
    fn apply(&mut self, escape: &str) {
        if let Some(link) = escape.strip_prefix("\x1b]8;") {
            let link = link.trim_end_matches(['\x07', '\\', '\x1b']);
            // With no address, it is the end of a link.
            let opens = link.split_once(';').is_some_and(|(_, uri)| !uri.is_empty());
            self.link = opens.then(|| escape.to_string());
            return;
        }
        let Some(params) = escape.strip_prefix("\x1b[").and_then(|e| e.strip_suffix('m')) else {
            return;
        };
        let mut params = params.split(';');
        while let Some(param) = params.next() {
            let Ok(code) = (if param.is_empty() { Ok(0) } else { param.parse::<u16>() }) else {
                continue;
            };
            match code {
                0 => self.attributes.clear(),
                1..=9 => self.set(code, param),
                22 => self.attributes.retain(|(slot, _)| *slot != 1 && *slot != 2),
                23..=29 => self.attributes.retain(|(slot, _)| *slot != code - 20),
                30..=37 | 90..=97 => self.set(Self::FOREGROUND, param),
                40..=47 | 100..=107 => self.set(Self::BACKGROUND, param),
                Self::FOREGROUND | Self::BACKGROUND => {
                    // 38;5;N or 38;2;R;G;B
                    let kind = params.next().unwrap_or_default();
                    let mut value = format!("{code};{kind}");
                    for part in params.by_ref().take(if kind == "2" { 3 } else { 1 }) {
                        value.push(';');
                        value.push_str(part);
                    }
                    self.set(code, &value);
                }
                39 => self.attributes.retain(|(slot, _)| *slot != Self::FOREGROUND),
                49 => self.attributes.retain(|(slot, _)| *slot != Self::BACKGROUND),
                _ => {}
            }
        }
    }

    fn set(&mut self, slot: u16, params: &str) {
        self.attributes.retain(|(s, _)| *s != slot);
        self.attributes.push((slot, format!("\x1b[{params}m")));
    }

    fn restore(&self, out: &mut String) {
        out.extend(self.link.as_deref());
        out.extend(self.attributes.iter().map(|(_, escape)| escape.as_str()));
    }

    fn close(&self, out: &mut String) {
        if self.link.is_some() {
            out.push_str(LINK_END);
        }
        if !self.attributes.is_empty() {
            out.push_str(RESET);
        }
    }
}

/// A block that everything inside it is set in from.
enum Container {
    Quote,
    /// A list item: the width of its bullet or number.
    Indent(usize),
}

/// What goes in front of a line for the blocks it is inside.
#[derive(Default)]
struct Prefix {
    text: String,
    width: usize,
}

/// One output line being filled.
struct Row {
    text: String,
    /// Columns used, prefix included.
    col: usize,
    /// Columns that were taken before anything was put on this line.
    start: usize,
    /// Whether a word has been placed, so that the next one may move to a new line.
    has_word: bool,
}

impl Row {
    fn new(prefix: &Prefix, indent: usize, style: &Style) -> Self {
        let mut text = prefix.text.clone();
        text.extend(std::iter::repeat_n(' ', indent));
        style.restore(&mut text);
        Row {
            text,
            col: prefix.width + indent,
            start: prefix.width + indent,
            has_word: false,
        }
    }

    fn push(&mut self, token: Token, style: &mut Style) {
        match token {
            Token::Escape(escape) => {
                self.text.push_str(escape);
                style.apply(escape);
            }
            Token::Space(_) => {
                self.text.push(' ');
                self.col += 1;
            }
            Token::Glyph(g, width) => {
                self.text.push_str(g);
                self.col += width;
            }
        }
    }
}

pub(crate) struct Wrapper<W> {
    out: W,
    width: usize,
    quote_marker: String,
    containers: Vec<Container>,
    /// The line being written, not yet laid out.
    line: Vec<u8>,
    /// The prefix of that line, if the containers have changed since its text was written.
    prefix: Option<Prefix>,
    /// Bytes of `line` that are never broken, and whose width continuation lines are indented by.
    lead: usize,
    style: Style,
    preformatted: bool,
    /// The spaces the next line starts with are to be dropped.
    trim: bool,
    widest: usize,
    /// Line ends written out so far.
    ended: usize,
}

impl<W: Write> Wrapper<W> {
    /// `quote_marker` is what goes in front of a quoted line, two columns wide.
    pub(crate) fn new(out: W, width: usize, quote_marker: String) -> Self {
        Wrapper {
            out,
            width,
            quote_marker,
            containers: Vec::new(),
            line: Vec::new(),
            prefix: None,
            lead: 0,
            style: Style::default(),
            preformatted: false,
            trim: false,
            widest: 0,
            ended: 0,
        }
    }

    pub(crate) fn push_quote(&mut self) {
        self.keep_prefix();
        self.containers.push(Container::Quote);
    }

    pub(crate) fn push_indent(&mut self, columns: usize) {
        self.keep_prefix();
        self.containers.push(Container::Indent(columns));
    }

    /// Changes the width of the innermost indent.
    pub(crate) fn set_indent(&mut self, columns: usize) {
        self.keep_prefix();
        if let Some(Container::Indent(current)) = self.containers.last_mut() {
            *current = columns;
        }
    }

    pub(crate) fn pop(&mut self) {
        self.keep_prefix();
        self.containers.pop();
    }

    /// Makes what is on the current line so far its lead, and returns the lead's width.
    pub(crate) fn hang(&mut self) -> usize {
        self.lead = self.line.len();
        visible_width(&String::from_utf8_lossy(&self.line))
    }

    /// Preformatted lines are prefixed but never broken.
    pub(crate) fn set_preformatted(&mut self, preformatted: bool) {
        self.preformatted = preformatted;
    }

    /// Drops the spaces at the start of the next line, as after a break made in the middle of text.
    pub(crate) fn trim_next_line(&mut self) {
        self.trim = true;
    }

    /// Whether nothing visible has been written to the current line.
    pub(crate) fn at_line_start(&self) -> bool {
        tokens(&String::from_utf8_lossy(&self.line))
            .iter()
            .all(|t| matches!(t, Token::Escape(_)))
    }

    /// How many lines have been finished: the index of the one that comes next.
    pub(crate) fn line_number(&self) -> usize {
        self.ended
    }

    /// Ends the current line, if anything is on it.
    pub(crate) fn break_line(&mut self) -> io::Result<()> {
        if self.at_line_start() {
            Ok(())
        } else {
            self.write_all(b"\n")
        }
    }

    /// Leaves an empty line, which keeps the bars of any quotation it is in.
    pub(crate) fn blank_line(&mut self) -> io::Result<()> {
        self.break_line()?;
        let prefix = self.current_prefix();
        self.ended += 1;
        writeln!(self.out, "{}", prefix.text.trim_end())
    }

    /// Columns taken in front of a line by the containers it is in.
    pub(crate) fn prefix_width(&self) -> usize {
        self.current_prefix().width
    }

    /// Columns left for content inside the current containers.
    pub(crate) fn available(&self) -> usize {
        self.width.saturating_sub(self.current_prefix().width)
    }

    /// The width, without its prefix, of the widest row the last finished line was laid out as.
    pub(crate) fn widest(&self) -> usize {
        self.widest
    }

    /// Lays out whatever is left on the last line.
    pub(crate) fn finish(mut self) -> io::Result<()> {
        if !self.line.is_empty() {
            self.end_line()?;
        }
        self.out.flush()
    }

    fn current_prefix(&self) -> Prefix {
        let mut prefix = Prefix::default();
        for container in &self.containers {
            let columns = match container {
                Container::Quote => 2,
                Container::Indent(columns) => *columns,
            };
            // Very deep nesting stops indenting, so that there is always room for text.
            if prefix.width + columns > self.width / 2 {
                break;
            }
            match container {
                Container::Quote => prefix.text.push_str(&self.quote_marker),
                Container::Indent(_) => prefix.text.extend(std::iter::repeat_n(' ', columns)),
            }
            prefix.width += columns;
        }
        prefix
    }

    fn keep_prefix(&mut self) {
        if self.prefix.is_none() && !self.at_line_start() {
            self.prefix = Some(self.current_prefix());
        }
    }

    fn end_line(&mut self) -> io::Result<()> {
        let bytes = std::mem::take(&mut self.line);
        let trim = std::mem::take(&mut self.trim);
        let line = String::from_utf8_lossy(&bytes);
        let prefix = self.prefix.take().unwrap_or_else(|| self.current_prefix());
        let lead = std::mem::take(&mut self.lead);
        let (lead, body) = line.split_at_checked(lead).unwrap_or(("", &line));
        let (lead, body) = (tokens(lead), tokens(body));

        self.widest = 0;
        let has_text = !lead.iter().chain(&body).all(|t| match t {
            Token::Escape(_) => true,
            Token::Space(_) => !self.preformatted,
            Token::Glyph(..) => false,
        });
        if !has_text {
            // A blank line: nothing to show, but its styling changes still count.
            self.follow(lead.iter().chain(&body));
            return Ok(());
        }

        let mut row = Row::new(&prefix, 0, &self.style);
        if self.preformatted {
            row.text.push_str(&line);
            self.follow(lead.iter().chain(&body));
            self.style.close(&mut row.text);
            return self.out.write_all(row.text.as_bytes());
        }
        for token in lead {
            row.push(token, &mut self.style);
        }
        self.wrap(row, &prefix, &body, trim)
    }

    /// Takes note of the styling changes in text that is not copied through token by token.
    fn follow<'a>(&mut self, tokens: impl Iterator<Item = &'a Token<'a>>) {
        for token in tokens {
            if let Token::Escape(escape) = token {
                self.style.apply(escape);
            }
        }
    }

    /// Fills rows with the words of `body`, starting after whatever `row` already holds. With
    /// `trim`, spaces before the first word are dropped.
    fn wrap(&mut self, mut row: Row, prefix: &Prefix, body: &[Token], trim: bool) -> io::Result<()> {
        // Continuation lines align under the lead, unless that would leave too little room.
        let indent = (row.col - row.start).min(self.width.saturating_sub(prefix.width) / 2);
        let mut gap = Vec::new();
        // Whether the spaces before the first word of a row are to be dropped.
        let mut wrapped = trim;
        let mut i = 0;
        while i < body.len() {
            if !matches!(body[i], Token::Glyph(..)) {
                gap.push(body[i]);
                i += 1;
                continue;
            }
            let word = &body[i..word_end(body, i)];
            i += word.len();
            let word_width: usize = word
                .iter()
                .map(|t| if let Token::Glyph(_, w) = t { *w } else { 0 })
                .sum();
            let gap_width = gap.iter().filter(|t| matches!(t, Token::Space(_))).count();

            if row.has_word && row.col + gap_width + word_width > self.width {
                self.next_row(&mut row, prefix, indent)?;
                wrapped = true;
            }
            for token in gap.drain(..) {
                // The space a line was broken at is dropped; its escapes are not.
                if !(wrapped && !row.has_word && matches!(token, Token::Space(_))) {
                    row.push(token, &mut self.style);
                }
            }
            for &token in word {
                // Only a word too long for a whole line gets here without room: break inside it.
                if let Token::Glyph(_, width) = token
                    && row.col + width > self.width
                    && row.col > row.start
                {
                    self.next_row(&mut row, prefix, indent)?;
                    wrapped = true;
                }
                row.push(token, &mut self.style);
            }
            row.has_word = true;
        }
        for token in gap {
            if let Token::Escape(_) = token {
                row.push(token, &mut self.style);
            }
        }
        self.widest = self.widest.max(row.col - prefix.width);
        self.style.close(&mut row.text);
        self.out.write_all(row.text.as_bytes())
    }

    fn next_row(&mut self, row: &mut Row, prefix: &Prefix, indent: usize) -> io::Result<()> {
        self.widest = self.widest.max(row.col - prefix.width);
        self.style.close(&mut row.text);
        writeln!(self.out, "{}", row.text)?;
        self.ended += 1;
        *row = Row::new(prefix, indent, &self.style);
        Ok(())
    }
}

impl<W: Write> Write for Wrapper<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for piece in buf.split_inclusive(|&b| b == b'\n') {
            if let Some(text) = piece.strip_suffix(b"\n") {
                self.line.extend_from_slice(text);
                self.end_line()?;
                self.out.write_all(b"\n")?;
                self.ended += 1;
            } else {
                self.line.extend_from_slice(piece);
            }
        }
        Ok(buf.len())
    }

    /// Passes the flush on; an unfinished line stays here until it ends.
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// What `text` shows: the text without its escape sequences.
pub(crate) fn plain(text: &str) -> String {
    tokens(text)
        .iter()
        .filter_map(|token| match token {
            Token::Escape(_) => None,
            Token::Space(s) | Token::Glyph(s, _) => Some(*s),
        })
        .collect()
}

/// The columns `text` occupies, with tabs advancing to the next stop.
pub(crate) fn visible_width(text: &str) -> usize {
    tokens(text).iter().fold(0, |col, token| col + columns(*token, col))
}

fn columns(token: Token, col: usize) -> usize {
    match token {
        Token::Escape(_) => 0,
        Token::Space("\t") => TAB_STOP - col % TAB_STOP,
        Token::Space(_) => 1,
        Token::Glyph(_, width) => width,
    }
}

/// `text` cut to `width` columns if it is wider, ending in `…`, with any style it leaves open closed.
pub(crate) fn clip(text: &str, width: usize) -> Cow<'_, str> {
    if visible_width(text) <= width {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    if width == 0 {
        return Cow::Owned(out);
    }
    let mut style = Style::default();
    let mut col = 0;
    for token in tokens(text) {
        match token {
            Token::Escape(escape) => {
                out.push_str(escape);
                style.apply(escape);
            }
            Token::Space(s) | Token::Glyph(s, _) => {
                // One column is kept for the marker.
                if col + columns(token, col) >= width {
                    break;
                }
                col += columns(token, col);
                out.push_str(s);
            }
        }
    }
    out.push('…');
    style.close(&mut out);
    Cow::Owned(out)
}

/// `line` scrolled sideways: the `by` columns that follow its first `fixed` are left out, so that
/// what is further right comes into view. A reversed `‹` marks the place, in the first of them.
pub(crate) fn shift(line: &str, fixed: usize, by: usize) -> Cow<'_, str> {
    if by == 0 || visible_width(line) <= fixed {
        return Cow::Borrowed(line);
    }
    let end = fixed + by + 1;
    let mut out = String::new();
    let mut style = Style::default();
    let mut col = 0;
    let mut marked = false;
    for token in tokens(line) {
        match token {
            Token::Escape(escape) => {
                out.push_str(escape);
                style.apply(escape);
            }
            Token::Space(s) | Token::Glyph(s, _) => {
                let from = col;
                let width = columns(token, col);
                col += width;
                if from >= fixed && !marked {
                    marked = true;
                    out.push_str("\x1b[0m\x1b[7m‹\x1b[0m");
                    style.restore(&mut out);
                }
                // Tabs are spelled out, as their stops would not move with the text.
                let spaces = if from < fixed || from >= end {
                    if s == "\t" {
                        width
                    } else {
                        out.push_str(s);
                        0
                    }
                } else {
                    // What is left of a wide character that straddles the edge.
                    col.saturating_sub(end)
                };
                out.extend(std::iter::repeat_n(' ', spaces));
            }
        }
    }
    Cow::Owned(out)
}

/// `line` with reverse video over the parts of its text in `ranges`, which are byte ranges of
/// [`plain`]`(line)`, in order. A grapheme that is partly in one is marked whole.
pub(crate) fn highlight(line: &str, ranges: &[Range<usize>]) -> String {
    const ON: &str = "\x1b[7m";
    const OFF: &str = "\x1b[27m";
    let mut out = String::with_capacity(line.len() + ranges.len() * (ON.len() + OFF.len()));
    let mut ranges = ranges.iter().peekable();
    let mut at = 0;
    let mut on = false;
    for token in tokens(line) {
        match token {
            Token::Escape(escape) => {
                out.push_str(escape);
                // It may have been a reset.
                if on {
                    out.push_str(ON);
                }
            }
            Token::Space(s) | Token::Glyph(s, _) => {
                while ranges.next_if(|range| range.end <= at).is_some() {}
                at += s.len();
                let marked = ranges.peek().is_some_and(|range| range.start < at);
                if marked != on {
                    out.push_str(if marked { ON } else { OFF });
                    on = marked;
                }
                out.push_str(s);
            }
        }
    }
    if on {
        out.push_str(OFF);
    }
    out
}

/// Cuts a line that is too wide for the screen, marking the cut with a reversed `›`.
pub(crate) fn truncate(line: &str, width: usize) -> Cow<'_, str> {
    if visible_width(line) <= width {
        return Cow::Borrowed(line);
    }
    let mut out = String::new();
    let mut style = Style::default();
    let mut col = 0;
    for token in tokens(line) {
        let token_width = columns(token, col);
        // One column is kept for the marker.
        if col + token_width >= width {
            break;
        }
        col += token_width;
        match token {
            Token::Escape(escape) => {
                out.push_str(escape);
                style.apply(escape);
            }
            Token::Space(s) | Token::Glyph(s, _) => out.push_str(s),
        }
    }
    // The reset below ends any style, but not a hyperlink.
    if style.link.is_some() {
        out.push_str(LINK_END);
    }
    if width > 0 {
        out.push_str("\x1b[0m\x1b[7m›\x1b[0m");
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: usize, text: &str) -> String {
        let mut out = Vec::new();
        let mut wrapper = Wrapper::new(&mut out, width, String::new());
        wrapper.write_all(text.as_bytes()).unwrap();
        wrapper.finish().unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn style_in_force_is_closed_at_a_break_and_reopened_after_it() {
        assert_eq!(
            layout(7, "\x1b[1m\x1b[38;2;1;2;3maaa bbb\x1b[22m ccc\x1b[39m ddd"),
            "\x1b[1m\x1b[38;2;1;2;3maaa bbb\x1b[22m\x1b[0m\n\x1b[38;2;1;2;3mccc\x1b[39m ddd"
        );
    }

    #[test]
    fn a_hyperlink_is_closed_at_a_break_and_reopened_after_it() {
        let open = "\x1b]8;id=1;http://x/;y\x1b\\";
        let end = LINK_END;
        assert_eq!(visible_width(&format!("{open}ab{end}")), 2);
        assert_eq!(
            layout(3, &format!("{open}aaa bbb{end} ccc")),
            format!("{open}aaa{end}\n{open}bbb{end}\nccc")
        );
        // Cutting a line short ends the link too, so that it doesn't run on to what is drawn next.
        let cut = truncate(&format!("{open}abcdef{end}"), 4).into_owned();
        assert_eq!(cut, format!("{open}abc{end}\x1b[0m\x1b[7m›\x1b[0m"));
        assert_eq!(clip(&format!("{open}abcdef{end}"), 4), format!("{open}abc…{end}"));
    }

    #[test]
    fn a_style_that_spans_lines_is_reopened_on_each() {
        assert_eq!(
            layout(20, "\x1b[3mone\ntwo\n\x1b[0mthree\n"),
            "\x1b[3mone\x1b[0m\n\x1b[3mtwo\x1b[0m\n\x1b[3m\x1b[0mthree\n"
        );
    }

    #[test]
    fn widths_ignore_escapes_and_count_wide_characters_twice() {
        assert_eq!(visible_width("\x1b[1mab\x1b[0m"), 2);
        assert_eq!(visible_width("漢字🎉"), 6);
        assert_eq!(visible_width("e\u{301}"), 1);
        assert_eq!(visible_width("\x1b]8;;http://x\x07link\x1b]8;;\x1b\\"), 4);
        assert_eq!(visible_width("a\tb"), 9);
    }

    #[test]
    fn closing_punctuation_stays_with_the_character_before_it() {
        assert_eq!(layout(4, "漢字。漢"), "漢\n字。\n漢");
    }

    #[test]
    fn clipping_ends_in_an_ellipsis_and_closes_what_was_open() {
        assert!(matches!(clip("abc", 3), Cow::Borrowed("abc")));
        assert_eq!(clip("abcd", 3), "ab…");
        assert_eq!(clip("\x1b[1mabcd\x1b[22m", 3), "\x1b[1mab…\x1b[0m");
        assert_eq!(clip("漢字漢", 4), "漢…");
        assert_eq!(clip("abc", 0), "");
    }

    #[test]
    #[expect(clippy::single_range_in_vec_init, reason = "lists of one range are meant")]
    fn highlighting_composes_with_styles_and_hyperlinks() {
        assert_eq!(highlight("abcd", &[1..3]), "a\x1b[7mbc\x1b[27md");
        assert_eq!(highlight("abcd", &[0..1, 3..4]), "\x1b[7ma\x1b[27mbc\x1b[7md\x1b[27m");
        assert_eq!(highlight("abcd", &[]), "abcd");
        // A reset inside a match does not end the marking, and one after it does no harm.
        assert_eq!(
            highlight("\x1b[1ma\x1b[0mb\x1b[3mc", &[0..2]),
            "\x1b[1m\x1b[7ma\x1b[0m\x1b[7mb\x1b[3m\x1b[7m\x1b[27mc"
        );
        let open = "\x1b]8;id=1;http://x/\x1b\\";
        let linked = format!("see {open}here{LINK_END} now");
        assert_eq!(plain(&linked), "see here now");
        assert_eq!(
            highlight(&linked, &[2..6]),
            format!("se\x1b[7me {open}\x1b[7mhe\x1b[27mre{LINK_END} now")
        );
        assert_eq!(visible_width(&highlight(&linked, &[2..6])), visible_width(&linked));
    }

    #[test]
    #[expect(clippy::single_range_in_vec_init, reason = "lists of one range are meant")]
    fn highlighting_takes_wide_characters_and_graphemes_whole() {
        assert_eq!(highlight("漢字x", &[3..6]), "漢\x1b[7m字\x1b[27mx");
        // An accent on its own still marks the letter it sits on.
        assert_eq!(highlight("e\u{301}f", &[0..1]), "\x1b[7me\u{301}\x1b[27mf");
        // Cutting the line afterwards leaves a sound marker, not a reversed tail.
        let cut = truncate(&highlight("abcdef", &[1..6]), 4).into_owned();
        assert_eq!(cut, "a\x1b[7mbc\x1b[0m\x1b[7m›\x1b[0m");
    }

    #[test]
    fn shifting_leaves_the_start_of_the_line_and_shows_what_is_further_on() {
        const MARK: &str = "\x1b[0m\x1b[7m‹\x1b[0m";
        assert!(matches!(shift("| abcdef", 2, 0), Cow::Borrowed(_)));
        assert!(matches!(shift("| ", 2, 4), Cow::Borrowed(_)));
        assert_eq!(shift("| abcdef", 2, 2), format!("| {MARK}def"));
        assert_eq!(shift("| ab", 2, 8), format!("| {MARK}"));
        // Styles carry over the gap, and past the mark.
        assert_eq!(
            shift("| \x1b[1mab\x1b[31mcdef\x1b[0m", 2, 2),
            format!("| \x1b[1m{MARK}\x1b[1ma\x1b[31m").replace("a\x1b[31m", "\x1b[31mdef\x1b[0m")
        );
        // Half a wide character is a space, and tab stops stay where they were.
        assert_eq!(shift("漢字漢", 0, 2), format!("{MARK} 漢"));
        assert_eq!(shift("a\tb", 0, 2), format!("{MARK}     b"));
        assert_eq!(visible_width(&shift("ab\tc", 0, 1)), visible_width("ab\tc") - 1);
    }

    #[test]
    fn truncating_marks_the_cut_and_leaves_short_lines_alone() {
        assert!(matches!(truncate("abcd", 4), Cow::Borrowed("abcd")));
        assert_eq!(truncate("abcde", 4), "abc\x1b[0m\x1b[7m›\x1b[0m");
        // A wide character that would straddle the edge is left out whole.
        assert_eq!(truncate("ab漢字", 4), "ab\x1b[0m\x1b[7m›\x1b[0m");
        assert_eq!(truncate("abc", 0), "");
    }
}
