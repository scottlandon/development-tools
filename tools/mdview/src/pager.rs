//! The full-screen pager over rendered lines, laid out again when the terminal changes width.

use crate::render::{CodeRegion, Rendered};
use crate::sanitize;
use crate::search::Pattern;
use crate::signals::{self, Received};
use crate::source::Document;
use crate::wrap::{self, truncate, visible_width};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    MouseEventKind,
};
use crossterm::style::{Attribute, SetAttribute};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::ops::{ControlFlow, Range};
use std::time::{Duration, Instant};

/// The keys, for the help screen and `--help`.
pub(crate) const KEYS: &str = "\x20 j k, Down Up          one line down, up
  Space f, b            a screen down, up (PgDn PgUp, Ctrl-F Ctrl-B)
  d u, Ctrl-D Ctrl-U    half a screen down, up
  g G, Home End         the top, the bottom
  < >, Left Right       scroll long code lines sideways
  /text ?text           search forward, back (capitals match case)
  n N, Esc              the next, previous match; stop marking
  ] [                   the next, previous heading
  t, :toc               contents: j k to choose, Enter to jump
  :n :p                 the next, previous file (; works as :)
  h, F1                 this help
  Ctrl-Z                suspend (fg to come back)
  q, :q, Ctrl-C         quit
";

/// How many lines are left above a match that has been jumped to.
const CONTEXT: usize = 3;

/// How often a followed file is looked at.
const FOLLOW_INTERVAL: Duration = Duration::from_millis(500);

/// The longest wait for an event before looking for signals again.
const TICK: Duration = Duration::from_millis(100);

/// How far one key press moves code sideways.
const SIDE_STEP: usize = 8;

/// How far one notch of the mouse wheel scrolls.
const WHEEL_LINES: isize = 3;

/// The terminal while the pager has it: raw mode and the alternate screen. Dropping this puts the
/// terminal back, whether the pager returned normally, failed or panicked.
struct TerminalGuard {
    /// Whether to capture the mouse.
    mouse: bool,
    /// Whether there is anything to put back.
    held: bool,
}

impl TerminalGuard {
    fn new(mouse: bool) -> Self {
        TerminalGuard { mouse, held: false }
    }

    fn take(&mut self) -> io::Result<()> {
        // Raw mode and key events go through /dev/tty when stdin is a pipe; crossterm handles that.
        enable_raw_mode()?;
        self.held = true;
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        if self.mouse {
            execute!(io::stdout(), EnableMouseCapture)?;
        }
        Ok(())
    }

    fn give_back(&mut self) {
        if !std::mem::take(&mut self.held) {
            return;
        }
        // Nothing useful to do if restoring fails: the terminal may well be gone.
        if self.mouse {
            let _ = execute!(io::stdout(), DisableMouseCapture);
        }
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// Why the event loop stopped.
#[derive(Debug, PartialEq)]
enum Pause {
    /// A key or a signal said to.
    Quit,
    /// Ctrl-Z.
    Suspend,
    /// The process was stopped by other means and then continued, so the terminal may not be as it
    /// was left.
    Continued,
}

/// The next thing to happen at the terminal, if it does within `wait`.
fn next_event(wait: Duration) -> io::Result<Option<TermEvent>> {
    Ok(if event::poll(wait)? { Some(event::read()?) } else { None })
}

/// What the line being typed in the status bar is for.
#[derive(Clone, Copy)]
enum Prompt {
    Command,
    Search { forward: bool },
}

impl Prompt {
    fn sign(self) -> char {
        match self {
            Prompt::Command => ':',
            Prompt::Search { forward: true } => '/',
            Prompt::Search { forward: false } => '?',
        }
    }
}

/// The search being repeated by `n` and `N`.
struct Search {
    pattern: Pattern,
    forward: bool,
    /// The line of the match last jumped to.
    current: Option<usize>,
}

#[derive(Clone, Copy)]
enum Mode {
    Normal,
    Typing(Prompt),
    /// The help screen, scrolled down this far.
    Help(usize),
    /// The table of contents, with this heading chosen.
    Contents(usize),
}

/// A way of moving up or down, in the document or anything else that scrolls.
#[derive(Clone, Copy)]
enum Motion {
    Top,
    Bottom,
    By(isize),
}

impl Motion {
    /// What the key does on a screen that shows `rows` lines. `ctrl` is for a letter typed with it.
    fn of(code: KeyCode, ctrl: bool, rows: usize) -> Option<Self> {
        let page = isize::try_from(rows).unwrap_or(isize::MAX).max(1);
        let half = (page / 2).max(1);
        Some(match (code, ctrl) {
            (KeyCode::Up, _) | (KeyCode::Char('k'), false) => Motion::By(-1),
            (KeyCode::Down, _) | (KeyCode::Char('j'), false) => Motion::By(1),
            (KeyCode::PageUp | KeyCode::Char('b'), _) => Motion::By(-page),
            (KeyCode::PageDown | KeyCode::Char('f'), _) | (KeyCode::Char(' '), false) => Motion::By(page),
            (KeyCode::Char('u'), _) => Motion::By(-half),
            (KeyCode::Char('d'), _) => Motion::By(half),
            (KeyCode::Home, _) | (KeyCode::Char('g'), false) => Motion::Top,
            (KeyCode::End, _) | (KeyCode::Char('G'), false) => Motion::Bottom,
            _ => return None,
        })
    }

    /// Where `position` ends up, going no further than `last`.
    fn from(self, position: usize, last: usize) -> usize {
        match self {
            Motion::Top => 0,
            Motion::Bottom => last,
            // `min` too: after the terminal grows, the old position can be past the new end.
            Motion::By(n) => position.saturating_add_signed(n).min(last),
        }
    }
}

/// Whether printing `lines` would leave all of them on a screen of this size, with a row to spare
/// for the prompt. A line too wide for the screen takes as many rows as the terminal wraps it over.
pub(crate) fn fits_screen(lines: &[String], width: u16, height: u16) -> bool {
    let rows: usize = lines
        .iter()
        .map(|line| visible_width(line).div_ceil(usize::from(width).max(1)).max(1))
        .sum();
    rows < usize::from(height)
}

/// Renders a document as lines for a terminal of the given width.
type Layout = Box<dyn Fn(&str, usize) -> io::Result<Rendered>>;

/// Where the view was in a document that is not on screen.
#[derive(Clone, Copy, Default)]
struct Place {
    scroll: usize,
    /// How many lines it had then.
    lines: usize,
    at_end: bool,
}

impl Place {
    /// The same place in a layout of `lines` lines: the same fraction of the way through, or the
    /// end if that's where it was.
    fn scroll_in(self, lines: usize) -> usize {
        if self.at_end {
            usize::MAX
        } else {
            (self.scroll * lines + self.lines / 2) / self.lines.max(1)
        }
    }
}

pub(crate) struct Pager {
    layout: Layout,
    /// Never empty.
    documents: Vec<Document>,
    /// The one on screen.
    current: usize,
    /// One for each document.
    places: Vec<Place>,
    view: Rendered,
    term_width: u16,
    scroll: usize,
    term_height: u16,
    /// How far code is scrolled sideways.
    shift: usize,
    mode: Mode,
    input: String,
    search: Option<Search>,
    /// Where the matches are on the lines that have any.
    matches: BTreeMap<usize, Vec<Range<usize>>>,
    /// Shown in the status bar until the next key press.
    message: Option<String>,
    /// Whether to take over the mouse, for its wheel.
    mouse: bool,
    /// Whether to watch the file on screen for changes.
    follow: bool,
    /// Why the followed file could not be read again.
    lost: Option<String>,
}

impl Pager {
    pub(crate) fn new(
        term_width: u16,
        term_height: u16,
        documents: Vec<Document>,
        layout: impl Fn(&str, usize) -> io::Result<Rendered> + 'static,
    ) -> io::Result<Self> {
        let mut pager = Pager {
            view: Rendered::default(),
            layout: Box::new(layout),
            places: vec![Place::default(); documents.len()],
            documents,
            current: 0,
            term_width,
            scroll: 0,
            term_height,
            shift: 0,
            mode: Mode::Normal,
            input: String::new(),
            search: None,
            matches: BTreeMap::new(),
            message: None,
            mouse: false,
            follow: false,
            lost: None,
        };
        pager.relayout()?;
        Ok(pager)
    }

    /// Scrolls with the mouse wheel. The terminal then passes the mouse on instead of selecting
    /// text with it, so this is only done when asked for.
    pub(crate) fn with_mouse(mut self, mouse: bool) -> Self {
        self.mouse = mouse;
        self
    }

    /// Shows the file on screen again whenever it is written to.
    pub(crate) fn with_follow(mut self, follow: bool) -> Self {
        self.follow = follow;
        self
    }

    /// Puts `message` in the status bar until a key is pressed.
    pub(crate) fn notify(&mut self, message: String) {
        self.message = Some(message);
    }

    /// Pages until told to quit. Returns the signal, if it was one that told.
    pub(crate) fn run(mut self) -> io::Result<Option<i32>> {
        // Before the terminal is touched, so that no signal can end the process with it changed.
        let received = Received::listen()?;
        let paged = self.page(&received);
        // A terminal that has gone away fails every write; the signal saying so is the news.
        match received.ending() {
            Some(signal) => Ok(Some(signal)),
            None => paged.map(|()| None),
        }
    }

    fn page(&mut self, received: &Received) -> io::Result<()> {
        let mut terminal = TerminalGuard::new(self.mouse);
        let mut out = io::stdout();
        loop {
            terminal.take()?;
            let pause = self.event_loop(&mut out, received, next_event)?;
            terminal.give_back();
            match pause {
                Pause::Quit => return Ok(()),
                Pause::Continued => {}
                Pause::Suspend => {
                    signals::suspend()?;
                    // `kill` continues a stopped job so that it can die; the terminal is the
                    // shell's then.
                    if received.ending().is_some() {
                        return Ok(());
                    }
                    // Continuing is expected here.
                    received.take_continued();
                }
            }
        }
    }

    fn event_loop(
        &mut self,
        out: &mut impl Write,
        received: &Received,
        mut next_event: impl FnMut(Duration) -> io::Result<Option<TermEvent>>,
    ) -> io::Result<Pause> {
        // Whether the screen needs drawing again.
        let mut stale = true;
        // When the followed file was last looked at.
        let mut looked: Option<Instant> = None;
        loop {
            // First, as there may be no terminal left to ask about or draw on.
            if received.ending().is_some() {
                return Ok(Pause::Quit);
            }
            if received.take_continued() {
                return Ok(Pause::Continued);
            }

            // A followed file is looked at every so often.
            if looked.is_none_or(|at| at.elapsed() >= FOLLOW_INTERVAL) {
                stale |= self.check_file();
                looked = Some(Instant::now());
            }

            if stale {
                // Refresh size before drawing to handle terminal resizes
                if let Some((width, height)) = crate::screen::size() {
                    self.resize(width, height)?;
                }
                self.draw(out)?;
                stale = false;
            }

            let Some(event) = next_event(TICK)? else {
                continue;
            };
            // Anything else (a resize, say) just redraws.
            stale = true;
            match event {
                TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                    if key.code == KeyCode::Char('z') && key.modifiers.contains(KeyModifiers::CONTROL) {
                        return Ok(Pause::Suspend);
                    }
                    if self.handle_key(key).is_break() {
                        return Ok(Pause::Quit);
                    }
                }
                // A captured mouse reports every movement, most of which change nothing.
                TermEvent::Mouse(mouse) => stale = self.handle_mouse(mouse.kind),
                _ => {}
            }
        }
    }

    /// Reads a followed file again if it has changed; says whether the screen is out of date. The
    /// view stays on the same lines, or at the end if that's where it was.
    fn check_file(&mut self) -> bool {
        if !self.follow {
            return false;
        }
        let Some(document) = self.documents.get_mut(self.current) else {
            return false;
        };
        match document.refresh() {
            Ok(changed) => {
                let found_again = self.lost.take().is_some();
                if changed {
                    self.reload();
                }
                changed || found_again
            }
            Err(e) => {
                let reason = e.to_string();
                let name = document.name.clone();
                let lost = Some(format!("{}: {reason}", self.short_name(&name)));
                let news = self.lost != lost;
                self.lost = lost;
                news
            }
        }
    }

    /// Lays out the new text of the document on screen.
    fn reload(&mut self) {
        let at_end = self.place().at_end;
        if let Err(e) = self.relayout() {
            self.notify(format!("cannot show the new text: {e}"));
            return;
        }
        // The line of the current match may now hold something else.
        self.forget_current_match();
        self.scroll = if at_end { usize::MAX } else { self.scroll }.min(self.max_scroll());
        if let Mode::Contents(chosen) = self.mode {
            self.mode = if self.view.headings.is_empty() {
                Mode::Normal
            } else {
                Mode::Contents(chosen.min(self.last_heading()))
            };
        }
    }

    /// Takes on a new terminal size. A new width means new lines, so the view stays the same
    /// fraction of the way through the document, or at its end if that's where it was.
    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        let place = self.place();
        let rows = self.content_rows();
        self.term_height = height;
        // Some pseudo-terminals report no width at all; keep the old layout then.
        if width == self.term_width || width == 0 {
            return Ok(());
        }
        // The current match is the same one in the new layout: count the matches before it.
        let current = self.search.as_ref().and_then(|s| s.current);
        let found = current.map(|line| {
            let before: usize = self.matches.range(..line).map(|(_, ranges)| ranges.len()).sum();
            let on_screen = (self.scroll..self.scroll + rows).contains(&line);
            (before, on_screen.then(|| line - self.scroll))
        });
        self.term_width = width;
        self.relayout()?;
        self.scroll = place.scroll_in(self.view.lines.len()).min(self.max_scroll());
        if let Some((before, row)) = found {
            let line = self.line_of_match(before);
            if let Some(search) = &mut self.search {
                search.current = line;
            }
            // Keep it on the same row of the screen, if it was on one.
            if let (Some(line), Some(row), false) = (line, row, place.at_end) {
                self.scroll = line.saturating_sub(row).min(self.max_scroll());
            }
        }
        Ok(())
    }

    /// The line holding the match that has `before` matches ahead of it, or else the last one.
    fn line_of_match(&self, mut before: usize) -> Option<usize> {
        for (&line, ranges) in &self.matches {
            if before < ranges.len() {
                return Some(line);
            }
            before -= ranges.len();
        }
        self.matches.keys().next_back().copied()
    }

    /// Lays the current document out again.
    fn relayout(&mut self) -> io::Result<()> {
        if let Some(document) = self.documents.get(self.current) {
            self.view = (self.layout)(&document.text, usize::from(self.term_width))?;
        }
        self.find_matches();
        self.shift = self.shift.min(self.max_shift());
        Ok(())
    }

    /// The code block that line `index` is part of.
    fn code_at(&self, index: usize) -> Option<&CodeRegion> {
        self.view.code.iter().find(|region| region.lines.contains(&index))
    }

    /// How far sideways there is to go before the end of the longest code line is on screen.
    fn max_shift(&self) -> usize {
        let code = self.view.code.iter().flat_map(|region| region.lines.clone());
        code.filter_map(|index| self.view.lines.get(index))
            .map(|line| visible_width(line).saturating_sub(usize::from(self.term_width)))
            .max()
            .unwrap_or(0)
    }

    fn shift_left(&mut self) {
        self.shift = self.shift.saturating_sub(SIDE_STEP);
    }

    fn shift_right(&mut self) {
        self.shift = (self.shift + SIDE_STEP).min(self.max_shift());
    }

    /// Scrolls sideways, if need be, to show the first match on line `index`.
    fn reveal(&mut self, index: usize) {
        let width = usize::from(self.term_width);
        let found = self.matches.get(&index).and_then(|ranges| ranges.first());
        let (Some(region), Some(line), Some(found)) = (self.code_at(index), self.view.lines.get(index), found) else {
            return;
        };
        let text = wrap::plain(line);
        let column = |at| text.get(..at).map_or(0, visible_width);
        let (start, end, fixed) = (column(found.start), column(found.end), region.fixed);
        // The marks at either edge take a column each.
        let left_of_screen = start >= fixed && start < fixed + self.shift + usize::from(self.shift > 0);
        if left_of_screen || end >= self.shift + width {
            self.shift = if end < width {
                0
            } else {
                let lead = width.saturating_sub(fixed) / 4;
                start.saturating_sub(fixed + lead).min(self.max_shift())
            };
        }
    }

    /// Has `n` and `N` go on from the screen, rather than from the match last jumped to.
    fn forget_current_match(&mut self) {
        if let Some(search) = &mut self.search {
            search.current = None;
        }
    }

    fn find_matches(&mut self) {
        self.matches.clear();
        if let Some(search) = &self.search {
            let found = self.view.lines.iter().enumerate().filter_map(|(i, line)| {
                let ranges = search.pattern.find(&wrap::plain(line));
                (!ranges.is_empty()).then_some((i, ranges))
            });
            self.matches.extend(found);
        }
    }

    fn place(&self) -> Place {
        Place {
            scroll: self.scroll,
            lines: self.view.lines.len(),
            at_end: self.scroll > 0 && self.scroll >= self.max_scroll(),
        }
    }

    /// Puts another document on screen, where it was last left.
    fn switch_to(&mut self, index: usize) {
        let left = self.place();
        if let Some(place) = self.places.get_mut(self.current) {
            *place = left;
        }
        let previous = std::mem::replace(&mut self.current, index);
        if let Err(e) = self.relayout() {
            self.current = previous;
            self.notify(format!("cannot show that file: {e}"));
            return;
        }
        self.forget_current_match();
        self.shift = 0;
        let place = self.places.get(index).copied().unwrap_or_default();
        self.scroll = place.scroll_in(self.view.lines.len()).min(self.max_scroll());
    }

    fn next_document(&mut self) {
        if self.current + 1 < self.documents.len() {
            self.switch_to(self.current + 1);
        } else {
            self.notify("no next file".to_string());
        }
    }

    fn previous_document(&mut self) {
        match self.current.checked_sub(1) {
            Some(index) => self.switch_to(index),
            None => self.notify("no previous file".to_string()),
        }
    }

    /// Applies one key press; `Break` means quit.
    fn handle_key(&mut self, key: KeyEvent) -> ControlFlow<()> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let code = match key.code {
            KeyCode::Char('c') if control => return ControlFlow::Break(()),
            // What a terminal sends as ^H and ^J.
            KeyCode::Char('h') if control => KeyCode::Backspace,
            KeyCode::Char('j') if control => KeyCode::Enter,
            code => code,
        };
        let ctrl = control && matches!(code, KeyCode::Char(_));
        let motion = Motion::of(code, ctrl, self.content_rows());
        self.message = None;

        match self.mode {
            Mode::Typing(prompt) => return self.typing_key(prompt, code, ctrl, motion),
            Mode::Help(top) => self.help_key(code, motion, top),
            Mode::Contents(chosen) => self.contents_key(code, motion, chosen),
            Mode::Normal => {
                if let Some(motion) = motion {
                    self.move_by(motion);
                } else if !ctrl {
                    return self.normal_key(code);
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Applies what the mouse did; says whether anything may have changed.
    fn handle_mouse(&mut self, kind: MouseEventKind) -> bool {
        let motion = match kind {
            MouseEventKind::ScrollUp => Motion::By(-WHEEL_LINES),
            MouseEventKind::ScrollDown => Motion::By(WHEEL_LINES),
            MouseEventKind::ScrollLeft => {
                self.shift_left();
                return true;
            }
            MouseEventKind::ScrollRight => {
                self.shift_right();
                return true;
            }
            _ => return false,
        };
        match self.mode {
            Mode::Help(top) => self.mode = Mode::Help(motion.from(top, self.last_help_row())),
            Mode::Contents(chosen) => self.mode = Mode::Contents(motion.from(chosen, self.last_heading())),
            Mode::Normal | Mode::Typing(_) => self.move_by(motion),
        }
        true
    }

    fn move_by(&mut self, motion: Motion) {
        self.scroll = motion.from(self.scroll, self.max_scroll());
    }

    fn normal_key(&mut self, code: KeyCode) -> ControlFlow<()> {
        match code {
            KeyCode::Char(';' | ':') => self.mode = Mode::Typing(Prompt::Command),
            KeyCode::Char('/') => self.mode = Mode::Typing(Prompt::Search { forward: true }),
            KeyCode::Char('?') => self.mode = Mode::Typing(Prompt::Search { forward: false }),
            KeyCode::Char('n') => self.repeat_search(false),
            KeyCode::Char('N') => self.repeat_search(true),
            KeyCode::Esc => {
                self.search = None;
                self.matches.clear();
            }
            KeyCode::Char('q') => return ControlFlow::Break(()),
            KeyCode::Char('h') | KeyCode::F(1) => self.mode = Mode::Help(0),
            KeyCode::Char('t') => self.open_contents(),
            KeyCode::Char('<') | KeyCode::Left => self.shift_left(),
            KeyCode::Char('>') | KeyCode::Right => self.shift_right(),
            KeyCode::Char(']') => self.next_heading(),
            KeyCode::Char('[') => self.previous_heading(),
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn help_key(&mut self, code: KeyCode, motion: Option<Motion>, top: usize) {
        if let Some(motion) = motion {
            self.mode = Mode::Help(motion.from(top, self.last_help_row()));
        } else if matches!(code, KeyCode::Esc | KeyCode::Char('q' | 'h') | KeyCode::F(1)) {
            self.mode = Mode::Normal;
        }
    }

    fn last_help_row(&self) -> usize {
        help_lines().len().saturating_sub(self.content_rows())
    }

    /// Goes on to the next heading that can be brought nearer the top.
    fn next_heading(&mut self) {
        let last = self.max_scroll();
        let lines = self.view.headings.iter().map(|h| h.line.min(last));
        match lines.clone().find(|&line| line > self.scroll) {
            Some(line) => self.scroll = line,
            None => self.notify("no next heading".to_string()),
        }
    }

    fn previous_heading(&mut self) {
        let mut lines = self.view.headings.iter().rev().map(|h| h.line);
        match lines.find(|&line| line < self.scroll) {
            Some(line) => self.scroll = line.min(self.max_scroll()),
            None => self.notify("no previous heading".to_string()),
        }
    }

    /// The heading whose section the top line of the screen is in.
    fn section(&self) -> Option<usize> {
        self.view.headings.iter().rposition(|h| h.line <= self.scroll)
    }

    fn last_heading(&self) -> usize {
        self.view.headings.len().saturating_sub(1)
    }

    fn open_contents(&mut self) {
        if self.view.headings.is_empty() {
            self.notify("no headings".to_string());
        } else {
            self.mode = Mode::Contents(self.section().unwrap_or(0));
        }
    }

    fn contents_key(&mut self, code: KeyCode, motion: Option<Motion>, chosen: usize) {
        if let Some(motion) = motion {
            self.mode = Mode::Contents(motion.from(chosen, self.last_heading()));
            return;
        }
        match code {
            KeyCode::Enter => {
                if let Some(line) = self.view.headings.get(chosen).map(|h| h.line) {
                    self.scroll = line.min(self.max_scroll());
                }
                self.mode = Mode::Normal;
            }
            KeyCode::Esc | KeyCode::Char('q' | 't') => self.mode = Mode::Normal,
            _ => {}
        }
    }

    /// The table of contents, and how far down it must be scrolled to show the chosen heading.
    fn contents(&self, chosen: usize) -> (Vec<String>, usize) {
        let mut lines = vec!["Contents".to_string(), String::new()];
        lines.extend(self.view.headings.iter().enumerate().map(|(i, heading)| {
            let indent = "  ".repeat(heading.level.saturating_sub(1));
            if i == chosen {
                format!("\x1b[7m> {indent}{}\x1b[0m", heading.text)
            } else {
                format!("  {indent}{}", heading.text)
            }
        }));
        let top = (chosen + 3).saturating_sub(self.content_rows());
        (lines, top)
    }

    fn typing_key(&mut self, prompt: Prompt, code: KeyCode, ctrl: bool, motion: Option<Motion>) -> ControlFlow<()> {
        match code {
            // A terminal can be made to send control characters that are not keys, in a paste or
            // as C1 bytes; they would be echoed back to it.
            KeyCode::Char(c) if c.is_control() => {}
            KeyCode::Char(c) if !ctrl => self.input.push(c),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Enter => {
                let input = std::mem::take(&mut self.input);
                self.mode = Mode::Normal;
                match prompt {
                    Prompt::Command => return self.run_command(input.trim()),
                    Prompt::Search { forward } => self.start_search(&input, forward),
                }
            }
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.input.clear();
            }
            _ => {
                if let Some(motion) = motion {
                    self.move_by(motion);
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Looks for `text`, or, given none, for what was looked for last.
    fn start_search(&mut self, text: &str, forward: bool) {
        if !text.is_empty() {
            self.search = Some(Search {
                pattern: Pattern::new(text),
                forward,
                current: None,
            });
            self.find_matches();
        } else if let Some(search) = &mut self.search {
            search.forward = forward;
        }
        self.find_next(forward);
    }

    /// `n`, or with `reverse`, `N`.
    fn repeat_search(&mut self, reverse: bool) {
        match self.search.as_ref().map(|s| s.forward != reverse) {
            Some(forward) => self.find_next(forward),
            None => self.notify("no previous search".to_string()),
        }
    }

    /// Goes to the next line with a match, from the current one if that is still on screen, and
    /// otherwise from the edge of the screen. Past the last one, it starts again at the other end.
    fn find_next(&mut self, forward: bool) {
        let rows = self.content_rows();
        let screen = self.scroll..self.scroll + rows;
        let Some(search) = &mut self.search else { return };
        let from = search.current.filter(|line| screen.contains(line));
        let lines = &self.matches;
        let ahead = if forward {
            lines.range(from.map_or(screen.start, |line| line + 1)..).next()
        } else {
            lines.range(..from.unwrap_or(screen.end)).next_back()
        };
        let around = if forward {
            lines.keys().next()
        } else {
            lines.keys().next_back()
        };
        let Some(line) = ahead.map(|(line, _)| line).or(around).copied() else {
            let message = format!("pattern not found: {}", sanitize::line(search.pattern.text()));
            self.notify(message);
            return;
        };
        search.current = Some(line);
        let sign = Prompt::Search {
            forward: search.forward,
        }
        .sign();
        let nth = lines.range(..=line).count();
        let mut message = format!(
            "{sign}{}  line {nth} of {} with a match",
            sanitize::line(search.pattern.text()),
            lines.len()
        );
        if ahead.is_none() {
            message.push_str(if forward {
                " (wrapped to the top)"
            } else {
                " (wrapped to the bottom)"
            });
        }
        let context = CONTEXT.min(rows.saturating_sub(1));
        self.scroll = line.saturating_sub(context).min(self.max_scroll());
        self.reveal(line);
        self.notify(message);
    }

    fn run_command(&mut self, command: &str) -> ControlFlow<()> {
        match command {
            "q" | "quit" => return ControlFlow::Break(()),
            "n" => self.next_document(),
            "p" => self.previous_document(),
            "toc" => self.open_contents(),
            "" => {}
            _ => self.notify(format!("unknown command: {}", sanitize::line(command))),
        }
        ControlFlow::Continue(())
    }

    fn content_rows(&self) -> usize {
        usize::from(self.bar_row())
    }

    /// The status bar takes the last row; everything above it shows content.
    fn bar_row(&self) -> u16 {
        self.term_height.saturating_sub(1)
    }

    fn max_scroll(&self) -> usize {
        self.view.lines.len().saturating_sub(self.content_rows())
    }

    fn draw(&self, out: &mut impl Write) -> io::Result<()> {
        // Nothing may pass the right edge: the terminal would wrap it over the next row, or, on
        // the last row, scroll the screen. Only code and the status bar can be that long.
        let width = usize::from(self.term_width);
        let document = matches!(self.mode, Mode::Normal | Mode::Typing(_));
        let (lines, top) = match self.mode {
            Mode::Help(top) => (Cow::Owned(help_lines()), top),
            Mode::Contents(chosen) => {
                let (lines, top) = self.contents(chosen);
                (Cow::Owned(lines), top)
            }
            Mode::Normal | Mode::Typing(_) => (Cow::Borrowed(&self.view.lines), self.scroll),
        };
        for row in 0..self.bar_row() {
            queue!(out, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
            let index = top + usize::from(row);
            if let Some(line) = lines.get(index) {
                let mut line = match self.matches.get(&index) {
                    Some(ranges) if document => Cow::Owned(wrap::highlight(line, ranges)),
                    _ => Cow::Borrowed(line.as_str()),
                };
                if let Some(region) = self.code_at(index).filter(|_| document) {
                    line = Cow::Owned(wrap::shift(&line, region.fixed, self.shift).into_owned());
                }
                write!(out, "\x1b[0m{}", truncate(&line, width))?;
            }
        }

        queue!(out, MoveTo(0, self.bar_row()), Clear(ClearType::CurrentLine))?;
        queue!(out, SetAttribute(Attribute::Reverse))?;
        write!(out, "{}", truncate(&self.status(), width))?;
        queue!(out, SetAttribute(Attribute::Reset))?;
        out.flush()
    }

    /// What the status bar says.
    fn status(&self) -> String {
        match self.mode {
            Mode::Typing(prompt) => return format!("{}{}", prompt.sign(), sanitize::line(&self.input)),
            Mode::Help(_) => return " help  q or Esc to close".to_string(),
            Mode::Contents(_) => return " contents  Enter to jump, q or Esc to close".to_string(),
            Mode::Normal => {}
        }
        if let Some(lost) = &self.lost {
            return format!(" {lost} (still watching)");
        }
        if let Some(message) = &self.message {
            return format!(" {message}");
        }
        let total = self.view.lines.len();
        let end = (self.scroll + self.content_rows()).min(total);
        let pct = (end * 100).checked_div(total).unwrap_or(100);
        let sideways = if self.shift > 0 {
            format!("  code +{}", self.shift)
        } else {
            String::new()
        };
        let section = self.section().and_then(|i| self.view.headings.get(i));
        let section = section.map_or_else(String::new, |h| format!("  § {}", h.text));
        let following = if self.follow { "following  " } else { "" };
        format!(
            " mdview  {}{following}{end}/{total}  {pct}%{sideways}  h for help{section}",
            self.file_label()
        )
    }

    /// The name of the file on screen, and which one it is if there are several.
    fn file_label(&self) -> String {
        let Some(document) = self.documents.get(self.current) else {
            return String::new();
        };
        let name = self.short_name(&document.name);
        if self.documents.len() > 1 {
            format!("{name} ({}/{})  ", self.current + 1, self.documents.len())
        } else if document.path.is_some() {
            format!("{name}  ")
        } else {
            String::new()
        }
    }

    /// The end of a long path, so that it leaves room for the rest of the status bar.
    fn short_name<'a>(&self, name: &'a str) -> Cow<'a, str> {
        let room = usize::from(self.term_width / 2).max(16);
        if visible_width(name) <= room {
            return Cow::Borrowed(name);
        }
        let mut tails = name.char_indices().filter_map(|(at, _)| name.get(at..));
        let tail = tails.find(|tail| visible_width(tail) < room).unwrap_or_default();
        Cow::Owned(format!("…{tail}"))
    }
}

fn help_lines() -> Vec<String> {
    ["Keys", ""]
        .into_iter()
        .chain(KEYS.lines())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests;
