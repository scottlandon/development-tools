use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::style::{Attribute, Color, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, terminal};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::io::{self, IsTerminal, Read, Write};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

type HighlightCtx = (SyntaxSet, ThemeSet);

// ── TTY input (bypasses crossterm's mio/kqueue reader) ───────────────────────

#[cfg(unix)]
use std::os::unix::io::{AsRawFd, IntoRawFd, RawFd};

/// When stdin is a pipe, dup /dev/tty onto fd 0 so crossterm's enable_raw_mode
/// (which calls tcsetattr on fd 0) has a real tty to work with.
#[cfg(unix)]
fn reattach_tty() -> io::Result<()> {
    if io::stdin().is_terminal() {
        return Ok(());
    }
    let fd = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")?
        .into_raw_fd();
    unsafe {
        if libc::dup2(fd, libc::STDIN_FILENO) == -1 {
            return Err(io::Error::last_os_error());
        }
        libc::close(fd);
    }
    Ok(())
}

#[cfg(unix)]
enum Key {
    Char(char),
    Esc,
    Enter,
    Backspace,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    CtrlC,
    Unknown,
}

/// Read one logical keypress from the tty. Escape sequences are consumed with a
/// short select(2) timeout so a bare Esc key is still recognisable.
#[cfg(unix)]
fn read_key(tty: &mut std::fs::File) -> io::Result<Key> {
    let mut b = [0u8; 1];
    tty.read_exact(&mut b)?;
    Ok(match b[0] {
        0x03 => Key::CtrlC,
        b'\r' | b'\n' => Key::Enter,
        0x7F | 0x08 => Key::Backspace,
        0x1B => {
            if !tty_ready(tty.as_raw_fd(), 50) {
                return Ok(Key::Esc);
            }
            let mut seq = [0u8; 8];
            let mut n = 0;
            while n < seq.len() && tty_ready(tty.as_raw_fd(), 10) {
                let mut c = [0u8; 1];
                if tty.read(&mut c).unwrap_or(0) == 0 {
                    break;
                }
                seq[n] = c[0];
                n += 1;
                if matches!(c[0], b'A'..=b'Z' | b'a'..=b'z' | b'~') {
                    break;
                }
            }
            match &seq[..n] {
                b"[A" | b"OA" => Key::Up,
                b"[B" | b"OB" => Key::Down,
                b"[5~" => Key::PageUp,
                b"[6~" => Key::PageDown,
                b"[H" | b"[1~" | b"OH" => Key::Home,
                b"[F" | b"[4~" | b"OF" => Key::End,
                _ => Key::Esc,
            }
        }
        c if c.is_ascii() => Key::Char(c as char),
        _ => Key::Unknown,
    })
}

/// Returns true if fd has data to read within `ms` milliseconds.
#[cfg(unix)]
fn tty_ready(fd: RawFd, ms: i64) -> bool {
    unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_SET(fd, &mut set);
        let mut tv = libc::timeval {
            tv_sec: ms / 1000,
            tv_usec: ((ms % 1000) * 1000) as libc::suseconds_t,
        };
        libc::select(fd + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv) > 0
    }
}

// ── Entry point ──────────────────────────────────────────────────────────────

fn main() {
    if let Err(e) = run() {
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

fn run() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;

    let opts =
        Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;

    let parser = Parser::new_ext(&input, opts);
    let (term_width, term_height) = terminal::size()
        .map(|(w, h)| (w as usize, h as usize))
        .unwrap_or((80, 24));

    // When piped, stream directly without the pager
    if !io::stdout().is_terminal() {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let mut renderer = Renderer::new(term_width);
        renderer.render(parser, &mut out)?;
        writeln!(out)?;
        return Ok(());
    }

    let mut buf: Vec<u8> = Vec::new();
    let mut renderer = Renderer::new(term_width);
    renderer.render(parser, &mut buf)?;

    let content = String::from_utf8_lossy(&buf);
    let lines: Vec<String> = content.split('\n').map(str::to_owned).collect();

    Pager::new(lines, term_width, term_height).run()
}

// ── Pager ────────────────────────────────────────────────────────────────────

enum Mode {
    Normal,
    Command,
}

struct Pager {
    lines: Vec<String>,
    scroll: usize,
    term_width: usize,
    term_height: usize,
    mode: Mode,
    cmd_buf: String,
}

impl Pager {
    fn new(lines: Vec<String>, term_width: usize, term_height: usize) -> Self {
        Pager {
            lines,
            scroll: 0,
            term_width,
            term_height,
            mode: Mode::Normal,
            cmd_buf: String::new(),
        }
    }

    fn run(mut self) -> io::Result<()> {
        #[cfg(unix)]
        reattach_tty()?;

        let mut out = io::stdout();
        enable_raw_mode()?;
        execute!(out, EnterAlternateScreen, Hide)?;
        let result = self.event_loop(&mut out);
        let _ = execute!(out, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
        result
    }

    fn event_loop(&mut self, out: &mut impl Write) -> io::Result<()> {
        // Open /dev/tty directly for key reading. This bypasses crossterm's
        // mio/kqueue event reader, which fails to register tty fds on macOS.
        #[cfg(unix)]
        let mut tty = std::fs::OpenOptions::new().read(true).write(false).open("/dev/tty")?;

        loop {
            // Refresh size each iteration to handle terminal resizes
            if let Ok((w, h)) = terminal::size() {
                self.term_width = w as usize;
                self.term_height = h as usize;
            }

            self.draw(out)?;

            #[cfg(unix)]
            match read_key(&mut tty)? {
                Key::Char(';') if matches!(self.mode, Mode::Normal) => {
                    self.mode = Mode::Command;
                }
                Key::Char('q') if matches!(self.mode, Mode::Normal) => return Ok(()),
                Key::Char('j') if matches!(self.mode, Mode::Normal) => self.scroll_by(1),
                Key::Char('k') if matches!(self.mode, Mode::Normal) => self.scroll_by(-1),
                Key::Up => self.scroll_by(-1),
                Key::Down => self.scroll_by(1),
                Key::PageUp => self.scroll_by(-(self.content_rows() as isize)),
                Key::PageDown => self.scroll_by(self.content_rows() as isize),
                Key::Home => self.scroll = 0,
                Key::End => self.scroll = self.max_scroll(),
                Key::CtrlC => return Ok(()),
                Key::Char(c) if matches!(self.mode, Mode::Command) => self.cmd_buf.push(c),
                Key::Backspace if matches!(self.mode, Mode::Command) => {
                    self.cmd_buf.pop();
                }
                Key::Enter if matches!(self.mode, Mode::Command) => {
                    let cmd = self.cmd_buf.trim().to_string();
                    self.mode = Mode::Normal;
                    self.cmd_buf.clear();
                    if cmd == "q" || cmd == "quit" {
                        return Ok(());
                    }
                }
                Key::Esc if matches!(self.mode, Mode::Command) => {
                    self.mode = Mode::Normal;
                    self.cmd_buf.clear();
                }
                _ => {}
            }
        }
    }

    fn content_rows(&self) -> usize {
        self.term_height.saturating_sub(1)
    }

    fn max_scroll(&self) -> usize {
        self.lines.len().saturating_sub(self.content_rows())
    }

    fn scroll_by(&mut self, delta: isize) {
        let max = self.max_scroll() as isize;
        self.scroll = (self.scroll as isize + delta).clamp(0, max) as usize;
    }

    fn draw(&self, out: &mut impl Write) -> io::Result<()> {
        let rows = self.content_rows();
        for row in 0..rows {
            execute!(out, MoveTo(0, row as u16), Clear(ClearType::CurrentLine))?;
            if let Some(line) = self.lines.get(self.scroll + row) {
                write!(out, "\x1b[0m{}", line)?;
            }
        }

        let bar_row = self.term_height.saturating_sub(1) as u16;
        execute!(out, MoveTo(0, bar_row), Clear(ClearType::CurrentLine))?;
        execute!(out, SetAttribute(Attribute::Reverse))?;
        match self.mode {
            Mode::Command => write!(out, ":{}", self.cmd_buf)?,
            Mode::Normal => {
                let end = (self.scroll + rows).min(self.lines.len());
                let pct = if self.lines.is_empty() {
                    100
                } else {
                    end * 100 / self.lines.len()
                };
                write!(
                    out,
                    " mdview  {end}/{total}  {pct}%  ; to enter command",
                    total = self.lines.len()
                )?;
            }
        }
        execute!(out, SetAttribute(Attribute::Reset))?;
        out.flush()
    }
}

// ── Renderer ─────────────────────────────────────────────────────────────────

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
            Event::Html(html) => write!(out, "{}", html)?,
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
                    writeln!(out, "┌─ {} {}", lang, bar)?;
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
                        let s = format!("{}{}. ", indent, n);
                        *n += 1;
                        s
                    }
                    Some(None) => format!("{}• ", indent),
                    None => String::new(),
                };
                write!(out, "\n{}", bullet)?;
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
                write!(out, "[image: {}]", label)?;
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
            TagEnd::Item => {}
            TagEnd::Link => {
                if let Some(url) = self.link_url.take() {
                    execute!(out, SetForegroundColor(Color::DarkGrey))?;
                    write!(out, " ({})", url)?;
                    execute!(out, ResetColor)?;
                    if self.bold {
                        execute!(out, SetAttribute(Attribute::Bold))?;
                    }
                    if self.italic {
                        execute!(out, SetAttribute(Attribute::Italic))?;
                    }
                }
            }
            TagEnd::Image => {}
            TagEnd::Table => writeln!(out)?,
            TagEnd::TableHead => {
                execute!(out, SetAttribute(Attribute::NormalIntensity))?;
                writeln!(out, "│")?;
            }
            TagEnd::TableRow => writeln!(out, "│")?,
            TagEnd::TableCell => {}
            _ => {}
        }
        Ok(())
    }

    fn emit_text<W: Write>(&mut self, text: &str, out: &mut W) -> io::Result<()> {
        if self.heading_level.is_some() {
            self.heading_buf.push_str(text);
        } else if self.in_code_block {
            self.code_block_buf.push_str(text);
        } else {
            write!(out, "{}", text)?;
        }
        Ok(())
    }

    fn write_highlighted_code<W: Write>(&mut self, out: &mut W) -> io::Result<()> {
        let lang = self.code_block_lang.take();
        let buf = std::mem::take(&mut self.code_block_buf);

        if self.highlight_ctx.is_none() {
            self.highlight_ctx = Some(Box::new((
                SyntaxSet::load_defaults_newlines(),
                ThemeSet::load_defaults(),
            )));
        }
        let (syntax_set, theme_set) = self.highlight_ctx.as_deref().unwrap();

        let syntax = lang
            .as_deref()
            .and_then(|l| syntax_set.find_syntax_by_token(l))
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text());

        let theme = &theme_set.themes["base16-ocean.dark"];
        let mut h = HighlightLines::new(syntax, theme);

        for line in LinesWithEndings::from(buf.as_str()) {
            let ranges = h
                .highlight_line(line, syntax_set)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
            let colored = syntect::util::as_24_bit_terminal_escaped(&ranges, false);
            let trimmed = colored.trim_end_matches('\n');
            writeln!(out, "  {}\x1b[0m", trimmed)?;
        }
        Ok(())
    }

    fn inline_code<W: Write>(&mut self, code: &str, out: &mut W) -> io::Result<()> {
        execute!(out, SetForegroundColor(Color::Cyan))?;
        write!(out, "`{}`", code)?;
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

        let display_text = if matches!(level, HeadingLevel::H1) {
            text.to_uppercase()
        } else {
            text.to_string()
        };

        writeln!(out, "{}{}", prefix, display_text)?;

        if let Some(ch) = underline_char {
            let width = (prefix.len() + display_text.len()).min(self.term_width);
            writeln!(out, "{}", ch.to_string().repeat(width))?;
        }

        execute!(out, ResetColor, SetAttribute(Attribute::Reset))?;
        writeln!(out)?;
        Ok(())
    }
}
