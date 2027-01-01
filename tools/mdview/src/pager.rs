//! The full-screen pager over rendered lines, laid out again when the terminal changes width.

use crate::render::{CodeRegion, Rendered};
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
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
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
                if let Ok((width, height)) = terminal::size() {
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
            let message = format!("pattern not found: {}", search.pattern.text());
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
            search.pattern.text(),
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
            _ => self.notify(format!("unknown command: {command}")),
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
            Mode::Typing(prompt) => return format!("{}{}", prompt.sign(), self.input),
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
mod tests {
    use super::*;
    use crate::render::{self, Heading};
    use crate::source::{self, tests::Scratch};
    use crate::theme::Theme;

    /// A document from standard input.
    fn piped(text: &str) -> Document {
        Document {
            name: "standard input".to_string(),
            text: text.to_string(),
            path: None,
            stamp: None,
        }
    }

    fn file(name: &str, text: &str) -> Document {
        Document {
            name: name.to_string(),
            path: Some(name.into()),
            ..piped(text)
        }
    }

    /// Lines as they are, those starting with `#` being headings.
    fn rendered(lines: Vec<String>) -> Rendered {
        let headings = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with('#'))
            .map(|(line, text)| {
                let level = text.len() - text.trim_start_matches('#').len();
                let text = text[level..].trim().to_string();
                Heading { line, level, text }
            })
            .collect();
        Rendered {
            lines,
            headings,
            code: Vec::new(),
        }
    }

    /// A pager whose layout is the text's own lines.
    fn showing(height: u16, documents: Vec<Document>) -> Pager {
        Pager::new(80, height, documents, |text, _| {
            Ok(rendered(text.lines().map(str::to_owned).collect()))
        })
        .unwrap()
    }

    fn numbered(prefix: &str, count: usize) -> String {
        let lines: Vec<String> = (0..count).map(|n| format!("{prefix}{n}")).collect();
        lines.join("\n")
    }

    /// Ten lines in a five-row terminal: four rows of content and the status bar.
    fn pager() -> Pager {
        showing(5, vec![piped(&numbered("line", 10))])
    }

    /// A pager over 600 columns of text, so that the number of lines depends on the width.
    fn reflowing(width: u16) -> Pager {
        Pager::new(width, 5, vec![piped("")], |_, width| {
            Ok(rendered((0..600 / width).map(|n| format!("{n:->width$}")).collect()))
        })
        .unwrap()
    }

    fn press(pager: &mut Pager, code: KeyCode) -> ControlFlow<()> {
        pager.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(pager: &mut Pager, c: char) -> ControlFlow<()> {
        pager.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn type_in(pager: &mut Pager, text: &str) {
        for c in text.chars() {
            assert!(press(pager, KeyCode::Char(c)).is_continue(), "{c} quit the pager");
        }
    }

    fn screen(pager: &Pager) -> String {
        let mut out = Vec::new();
        pager.draw(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn scrolling_stops_at_both_ends() {
        let mut p = pager();
        for (code, scroll) in [
            (KeyCode::Up, 0),
            (KeyCode::Down, 1),
            (KeyCode::Char('j'), 2),
            (KeyCode::Char('k'), 1),
            (KeyCode::PageDown, 5),
            (KeyCode::PageDown, 6),
            (KeyCode::Down, 6),
            (KeyCode::PageUp, 2),
            (KeyCode::End, 6),
            (KeyCode::Home, 0),
        ] {
            assert!(press(&mut p, code).is_continue());
            assert_eq!(p.scroll, scroll, "after {code:?}");
        }
    }

    #[test]
    fn pages_half_pages_and_the_ends() {
        let mut p = showing(11, vec![piped(&numbered("line", 100))]);
        for (key, ctrled, scroll) in [
            (' ', false, 10),
            ('f', false, 20),
            ('f', true, 30),
            ('b', false, 20),
            ('b', true, 10),
            ('d', false, 15),
            ('d', true, 20),
            ('u', false, 15),
            ('u', true, 10),
            ('G', false, 90),
            ('d', false, 90),
            ('g', false, 0),
            ('u', false, 0),
        ] {
            let press = if ctrled {
                ctrl(&mut p, key)
            } else {
                press(&mut p, KeyCode::Char(key))
            };
            assert!(press.is_continue());
            assert_eq!(p.scroll, scroll, "after {key:?}, control {ctrled}");
        }
        // Other letters with control are not the plain ones.
        for key in ['j', 'g', 'q', 'n'] {
            let _ = ctrl(&mut p, key);
            assert_eq!((p.scroll, p.message.is_some()), (0, false), "{key}");
        }
    }

    #[test]
    fn half_a_screen_of_one_row_still_moves() {
        let mut p = showing(2, vec![piped("a\nb\nc")]);
        let _ = press(&mut p, KeyCode::Char('d'));
        assert_eq!(p.scroll, 1);
    }

    #[test]
    fn help_is_shown_scrolled_and_closed() {
        for open in [KeyCode::Char('h'), KeyCode::F(1)] {
            for close in [KeyCode::Char('q'), KeyCode::Char('h'), KeyCode::Esc, KeyCode::F(1)] {
                let mut p = pager();
                let _ = press(&mut p, KeyCode::Down);
                let _ = press(&mut p, open);
                assert!(screen(&p).contains("Keys") && screen(&p).contains("q or Esc to close"));
                assert!(press(&mut p, KeyCode::Char('x')).is_continue());
                assert!(press(&mut p, close).is_continue(), "{close:?} quit the pager");
                assert!(screen(&p).contains("line1") && !screen(&p).contains("Keys"));
                assert_eq!(p.scroll, 1);
            }
        }
        let mut p = pager();
        let _ = press(&mut p, KeyCode::Char('h'));
        assert!(!screen(&p).contains("quit"));
        let _ = press(&mut p, KeyCode::Char('G'));
        assert!(screen(&p).contains("quit") && !screen(&p).contains("Keys"));
        assert_eq!(p.scroll, 0, "the document moved");
        assert!(ctrl(&mut p, 'c').is_break());
    }

    #[test]
    fn the_wheel_scrolls_what_is_on_screen() {
        let mut p = pager();
        p.handle_mouse(MouseEventKind::ScrollDown);
        assert_eq!(p.scroll, 3);
        p.handle_mouse(MouseEventKind::ScrollDown);
        p.handle_mouse(MouseEventKind::ScrollDown);
        assert_eq!(p.scroll, 6);
        assert!(p.handle_mouse(MouseEventKind::ScrollUp));
        assert!(!p.handle_mouse(MouseEventKind::Moved));
        assert_eq!(p.scroll, 3);
        let _ = press(&mut p, KeyCode::Char('h'));
        p.handle_mouse(MouseEventKind::ScrollDown);
        assert!(!screen(&p).contains("Keys"));
        assert_eq!(p.scroll, 3);
    }

    #[test]
    fn scrolling_up_after_the_terminal_grew_lands_inside_the_document() {
        let mut p = pager();
        let _ = press(&mut p, KeyCode::End);
        p.term_height = 9;
        let _ = press(&mut p, KeyCode::Up);
        assert_eq!(p.scroll, 2);
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        assert!(press(&mut pager(), KeyCode::Char('q')).is_break());
        assert!(ctrl(&mut pager(), 'c').is_break());
        let mut p = pager();
        type_in(&mut p, ";");
        assert!(ctrl(&mut p, 'c').is_break());
    }

    #[test]
    fn command_mode_runs_q_and_quit_only() {
        for (command, quits) in [("q", true), ("quit", true), (" q ", true), ("x", false), ("", false)] {
            let mut p = pager();
            type_in(&mut p, ";");
            type_in(&mut p, command);
            assert_eq!(press(&mut p, KeyCode::Enter).is_break(), quits, "{command:?}");
        }
    }

    #[test]
    fn command_mode_can_be_edited_and_cancelled() {
        let mut p = pager();
        type_in(&mut p, ";qjk");
        assert!(screen(&p).contains(":qjk"));
        let _ = press(&mut p, KeyCode::Backspace);
        let _ = ctrl(&mut p, 'h');
        assert!(screen(&p).contains(":q\x1b"));
        let _ = press(&mut p, KeyCode::Esc);
        assert!(screen(&p).contains("h for help"));
        assert_eq!(p.scroll, 0);
        type_in(&mut p, ";");
        assert!(ctrl(&mut p, 'j').is_continue(), "an empty command does nothing");
    }

    #[test]
    fn esc_outside_command_mode_does_nothing() {
        let mut p = pager();
        assert!(press(&mut p, KeyCode::Esc).is_continue());
        assert_eq!(p.scroll, 0);
    }

    #[test]
    fn the_screen_shows_the_visible_lines_and_position() {
        let mut p = pager();
        let first = screen(&p);
        assert!(first.contains("line3") && !first.contains("line4"), "{first:?}");
        assert!(first.contains(" mdview  4/10  40%"), "{first:?}");
        let _ = press(&mut p, KeyCode::End);
        let last = screen(&p);
        assert!(last.contains("line9") && !last.contains("line5"), "{last:?}");
        assert!(last.contains(" mdview  10/10  100%"), "{last:?}");
    }

    #[test]
    fn an_empty_document_is_at_one_hundred_percent() {
        let empty = showing(5, vec![piped("")]);
        assert!(screen(&empty).contains("0/0  100%"));
    }

    #[test]
    fn a_new_width_lays_the_document_out_again_at_the_same_place() {
        let mut p = reflowing(20);
        for _ in 0..15 {
            let _ = press(&mut p, KeyCode::Down);
        }
        p.resize(10, 5).unwrap();
        assert_eq!((p.view.lines.len(), p.scroll), (60, 30));
        p.resize(30, 5).unwrap();
        assert_eq!((p.view.lines.len(), p.scroll), (20, 10));
        let _ = press(&mut p, KeyCode::Home);
        p.resize(20, 5).unwrap();
        assert_eq!((p.view.lines.len(), p.scroll), (30, 0));
    }

    #[test]
    fn a_resize_at_the_end_stays_at_the_end() {
        let mut p = reflowing(20);
        let _ = press(&mut p, KeyCode::End);
        p.resize(10, 5).unwrap();
        assert_eq!(p.scroll, 56);
        p.resize(30, 9).unwrap();
        assert_eq!(p.scroll, 12);
    }

    #[test]
    fn a_change_of_height_alone_or_an_unknown_width_keeps_the_layout() {
        let mut p = reflowing(20);
        p.resize(0, 9).unwrap();
        p.resize(20, 9).unwrap();
        assert_eq!((p.term_width, p.term_height, p.view.lines.len()), (20, 9, 30));
    }

    #[test]
    fn lines_wider_than_the_terminal_are_cut_with_a_marker() {
        let mut p = showing(3, vec![piped("0123456789")]);
        p.term_width = 8;
        let shown = screen(&p);
        assert!(shown.contains("0123456\x1b[0m\x1b[7m›"), "{shown:?}");
        assert!(!shown.contains("01234567"), "{shown:?}");
        // The status bar too.
        assert!(shown.contains(" mdview\x1b[0m\x1b[7m›"), "{shown:?}");
    }

    /// Twenty lines, with headings on lines 2, 8 and 18.
    fn sections() -> Pager {
        let mut lines: Vec<String> = (0..20).map(|n| format!("line{n}")).collect();
        lines[2] = "# One".to_string();
        lines[8] = "## Two".to_string();
        lines[18] = "### Three".to_string();
        showing(5, vec![piped(&lines.join("\n"))])
    }

    #[test]
    fn brackets_jump_between_headings() {
        let mut p = sections();
        assert!(!screen(&p).contains('§'));
        // The last heading can only come as near the top as the end of the document allows.
        for (key, scroll, section) in [(']', 2, "One"), (']', 8, "Two"), (']', 16, "Two")] {
            let _ = press(&mut p, KeyCode::Char(key));
            assert_eq!(p.scroll, scroll);
            assert!(screen(&p).contains(&format!("§ {section}")), "{:?}", screen(&p));
        }
        let _ = press(&mut p, KeyCode::Char(']'));
        assert!(screen(&p).contains("no next heading"));
        for scroll in [8, 2] {
            let _ = press(&mut p, KeyCode::Char('['));
            assert_eq!(p.scroll, scroll);
        }
        let _ = press(&mut p, KeyCode::Char('['));
        assert!(screen(&p).contains("no previous heading"));
        assert_eq!(p.scroll, 2);
    }

    #[test]
    fn the_contents_are_listed_by_level_and_jumped_from() {
        let mut p = sections();
        let _ = press(&mut p, KeyCode::Char('t'));
        let shown = screen(&p);
        assert!(
            shown.contains("Contents") && shown.contains("\x1b[7m> One\x1b[0m"),
            "{shown:?}"
        );
        let _ = press(&mut p, KeyCode::Char('j'));
        let shown = screen(&p);
        assert!(shown.contains("\x1b[7m>   Two\x1b[0m"), "{shown:?}");
        // The list scrolls to keep the chosen one in sight.
        let _ = press(&mut p, KeyCode::Down);
        let _ = press(&mut p, KeyCode::Down);
        let shown = screen(&p);
        assert!(
            shown.contains(">     Three") && !shown.contains("Contents"),
            "{shown:?}"
        );
        let _ = press(&mut p, KeyCode::Char('k'));
        assert!(press(&mut p, KeyCode::Enter).is_continue());
        assert_eq!(p.scroll, 8);
        assert!(screen(&p).contains("## Two"));
        // It opens on the section being read.
        type_in(&mut p, ":toc");
        let _ = press(&mut p, KeyCode::Enter);
        assert!(screen(&p).contains(">   Two"));
        let _ = press(&mut p, KeyCode::Char('g'));
        for close in [KeyCode::Char('q'), KeyCode::Esc, KeyCode::Char('t')] {
            assert!(press(&mut p, close).is_continue(), "{close:?} quit the pager");
            assert_eq!(p.scroll, 8, "{close:?}");
            assert!(screen(&p).contains("## Two") && !screen(&p).contains("Contents"));
            let _ = press(&mut p, KeyCode::Char('t'));
        }
    }

    #[test]
    fn a_document_without_headings_has_no_contents() {
        let mut p = pager();
        for key in ['t', ']', '['] {
            let _ = press(&mut p, KeyCode::Char(key));
            assert!(screen(&p).contains(" no "), "{key}: {:?}", screen(&p));
            assert_eq!(p.scroll, 0);
        }
        assert!(press(&mut p, KeyCode::Char('q')).is_break());
    }

    /// Forty lines with `needle` on lines 5, 20 and 22, the last in capitals.
    fn haystack() -> Pager {
        let mut lines: Vec<String> = (0..40).map(|n| format!("line{n}")).collect();
        lines[5] = "a needle".to_string();
        lines[20] = "needle, needle".to_string();
        lines[22] = "NEEDLE".to_string();
        showing(11, vec![piped(&lines.join("\n"))])
    }

    fn search(p: &mut Pager, typed: &str) {
        type_in(p, typed);
        assert!(press(p, KeyCode::Enter).is_continue());
    }

    /// Presses each key and checks the match it lands on: the line, and the top of the screen.
    fn lands(p: &mut Pager, steps: &[(char, usize, usize)]) {
        for &(key, line, scroll) in steps {
            let _ = press(p, KeyCode::Char(key));
            let current = p.search.as_ref().and_then(|s| s.current);
            assert_eq!((current, p.scroll), (Some(line), scroll), "after {key}");
        }
    }

    #[test]
    fn a_search_jumps_near_the_top_and_n_goes_round_the_matches() {
        let mut p = haystack();
        search(&mut p, "/needle");
        assert_eq!(p.scroll, 2);
        assert!(screen(&p).contains("a \x1b[7mneedle\x1b[27m"), "{:?}", screen(&p));
        assert!(screen(&p).contains("/needle  line 1 of 3"), "{:?}", screen(&p));
        lands(&mut p, &[('n', 20, 17), ('n', 22, 19), ('n', 5, 2)]);
        assert!(screen(&p).contains("wrapped to the top"));
        lands(&mut p, &[('N', 22, 19)]);
        assert!(screen(&p).contains("wrapped to the bottom"));
        lands(&mut p, &[('N', 20, 17), ('N', 5, 2)]);
        assert!(!screen(&p).contains("wrapped"));
    }

    #[test]
    fn a_search_backward_starts_from_the_bottom_of_the_screen() {
        let mut p = haystack();
        let _ = press(&mut p, KeyCode::End);
        search(&mut p, "?needle");
        assert_eq!(p.scroll, 19);
        assert!(screen(&p).contains("?needle  line 3 of 3"), "{:?}", screen(&p));
        lands(&mut p, &[('n', 20, 17), ('n', 5, 2), ('N', 20, 17)]);
    }

    #[test]
    fn once_scrolled_away_n_goes_on_from_the_screen() {
        let mut p = haystack();
        search(&mut p, "/needle");
        let _ = press(&mut p, KeyCode::Char('G'));
        lands(&mut p, &[('N', 22, 19)]);
        let _ = press(&mut p, KeyCode::Char('g'));
        lands(&mut p, &[('n', 5, 2)]);
    }

    #[test]
    fn a_capital_in_the_pattern_makes_case_count() {
        let mut p = haystack();
        search(&mut p, "/NEEDLE");
        assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [22]);
        search(&mut p, "/needle");
        assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [5, 20, 22]);
        assert_eq!(p.matches[&20].len(), 2);
    }

    #[test]
    fn what_is_not_there_is_said_not_to_be() {
        let mut p = haystack();
        let _ = press(&mut p, KeyCode::Down);
        search(&mut p, "/haystack");
        assert!(screen(&p).contains("pattern not found: haystack"));
        assert_eq!(p.scroll, 1);
        let _ = press(&mut p, KeyCode::Char('n'));
        assert!(screen(&p).contains("pattern not found"));
        let mut p = haystack();
        for key in ['n', 'N'] {
            let _ = press(&mut p, KeyCode::Char(key));
            assert!(screen(&p).contains("no previous search"));
        }
        search(&mut p, "/");
        assert!(p.search.is_none());
    }

    #[test]
    fn the_pattern_can_be_edited_cancelled_and_cleared() {
        let mut p = haystack();
        type_in(&mut p, "/qx");
        assert!(screen(&p).contains("/qx\x1b"));
        let _ = press(&mut p, KeyCode::Backspace);
        assert!(screen(&p).contains("/q\x1b"));
        let _ = press(&mut p, KeyCode::Esc);
        assert!(p.search.is_none() && screen(&p).contains("h for help"));
        search(&mut p, "/needle");
        // An empty pattern is the last one again.
        search(&mut p, "/");
        assert_eq!(p.search.as_ref().and_then(|s| s.current), Some(20));
        let _ = press(&mut p, KeyCode::Esc);
        assert!(!screen(&p).contains("\x1b[7mneedle"));
        assert!(p.search.is_none() && p.matches.is_empty());
    }

    #[test]
    fn matches_are_found_again_after_a_resize_and_the_current_one_stays_put() {
        let words: Vec<String> = (0..60).map(|n| format!("word{n}")).collect();
        let text = format!("{} **Need** 漢字 {}", words.join(" "), words.join(" "));
        let options = render::Options {
            color: true,
            links: false,
            theme: Theme::Dark,
            width: 40,
        };
        let layout = move |text: &str, width| render::render_lines(text, &render::Options { width, ..options });
        let mut p = Pager::new(40, 6, vec![piped(&text)], layout).unwrap();
        search(&mut p, "/漢字");
        let row_of = |p: &Pager| {
            let line = p.search.as_ref().and_then(|s| s.current).unwrap();
            assert!(wrap::plain(&p.view.lines[line]).contains("漢字"));
            line - p.scroll
        };
        let row = row_of(&p);
        for width in [20, 75, 33] {
            p.resize(width, 6).unwrap();
            assert_eq!(p.matches.len(), 1, "{width}");
            assert_eq!(row_of(&p), row, "{width}");
            assert!(screen(&p).contains("\x1b[7m漢字\x1b[27m"), "{width}: {:?}", screen(&p));
        }
    }

    #[test]
    fn a_search_carries_over_to_the_next_file() {
        let mut p = showing(5, vec![file("a.md", "x\nneedle"), file("b.md", "needle\ny")]);
        search(&mut p, "/needle");
        search(&mut p, ":n");
        assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [0]);
        assert!(screen(&p).contains("\x1b[7mneedle"));
    }

    /// A pager over the real renderer, without colour.
    fn markdown(width: u16, height: u16, text: &str) -> Pager {
        let options = render::Options {
            color: false,
            links: false,
            theme: Theme::Dark,
            width: usize::from(width),
        };
        let layout = move |text: &str, width| render::render_lines(text, &render::Options { width, ..options });
        Pager::new(width, height, vec![piped(text)], layout).unwrap()
    }

    const LONG_CODE: &str = "prose\n\n```\nshort\n0123456789abcdefghijklmnopqrstuvwxyz needle\n```\n";

    #[test]
    fn code_scrolls_sideways_and_nothing_else_does() {
        let mut p = markdown(20, 10, LONG_CODE);
        assert!(
            screen(&p).contains("  0123456789abcdefg\x1b[0m\x1b[7m›"),
            "{:?}",
            screen(&p)
        );
        let _ = press(&mut p, KeyCode::Right);
        let shown = screen(&p);
        assert!(shown.contains("  \x1b[0m\x1b[7m‹\x1b[0m9abcdefghijklmno"), "{shown:?}");
        assert!(shown.contains("prose"), "{shown:?}");
        assert!(p.status().contains("code +8"), "{}", p.status());
        // No further than the end of the longest line, which is then in view.
        for _ in 0..9 {
            let _ = press(&mut p, KeyCode::Char('>'));
        }
        assert_eq!(p.shift, 25);
        assert!(screen(&p).contains("xyz needle\x1b["), "{:?}", screen(&p));
        let _ = press(&mut p, KeyCode::Char('<'));
        assert_eq!(p.shift, 17);
        p.handle_mouse(MouseEventKind::ScrollLeft);
        p.handle_mouse(MouseEventKind::ScrollLeft);
        let _ = press(&mut p, KeyCode::Left);
        assert_eq!(p.shift, 0);
        p.handle_mouse(MouseEventKind::ScrollRight);
        assert_eq!(p.shift, 8);
        // A wider screen needs less of it.
        p.resize(42, 10).unwrap();
        assert_eq!(p.shift, 3);
    }

    #[test]
    fn nothing_scrolls_sideways_without_long_code() {
        let mut p = markdown(20, 10, "some words that are long enough to wrap\n\n```\nshort\n```\n");
        let _ = press(&mut p, KeyCode::Right);
        assert_eq!(p.shift, 0);
    }

    #[test]
    fn a_match_off_the_side_of_the_screen_is_brought_into_view() {
        let mut p = markdown(20, 10, LONG_CODE);
        search(&mut p, "/needle");
        assert!(screen(&p).contains("\x1b[7mneedle\x1b[27m"), "{:?}", screen(&p));
        search(&mut p, "/0123");
        assert_eq!(p.shift, 0);
        assert!(screen(&p).contains("\x1b[7m0123\x1b[27m"), "{:?}", screen(&p));
    }

    /// A pager following a file that starts with `text`.
    fn following(text: &str) -> (Scratch, Pager) {
        let dir = Scratch::new();
        std::fs::write(dir.path("a.md"), text).unwrap();
        let document = source::load(dir.path("a.md").as_os_str()).unwrap();
        (dir, showing(5, vec![document]).with_follow(true))
    }

    #[test]
    fn a_followed_file_is_shown_again_when_it_changes() {
        let (dir, mut p) = following(&numbered("line", 10));
        assert!(!p.check_file(), "nothing has happened");
        assert!(p.status().contains("following  4/10"), "{}", p.status());

        // Away from the end, the view stays where it is.
        let _ = press(&mut p, KeyCode::Down);
        std::fs::write(dir.path("a.md"), numbered("line", 20)).unwrap();
        assert!(p.check_file());
        assert_eq!((p.scroll, p.view.lines.len()), (1, 20));

        // At the end, it stays at the end.
        let _ = press(&mut p, KeyCode::End);
        std::fs::write(dir.path("a.md"), numbered("line", 30)).unwrap();
        assert!(p.check_file());
        assert_eq!(p.scroll, 26);
        assert!(screen(&p).contains("line29"));

        // A file that shrinks is not scrolled past.
        std::fs::write(dir.path("a.md"), "short").unwrap();
        assert!(p.check_file());
        assert_eq!(p.scroll, 0);
        assert!(screen(&p).contains("short"));
    }

    #[test]
    fn a_followed_file_that_goes_away_is_waited_for() {
        let (dir, mut p) = following("here");
        std::fs::remove_file(dir.path("a.md")).unwrap();
        assert!(p.check_file());
        assert!(!p.check_file(), "said once");
        assert!(
            screen(&p).contains("here") && p.status().contains("still watching"),
            "{}",
            p.status()
        );
        std::fs::write(dir.path("a.md"), "back").unwrap();
        assert!(p.check_file());
        assert!(screen(&p).contains("back") && !p.status().contains("watching"));
    }

    #[test]
    fn a_change_keeps_the_search_and_mends_the_contents() {
        let (dir, mut p) = following("# A\nx\n# B\nneedle");
        search(&mut p, "/needle");
        let _ = press(&mut p, KeyCode::Char('t'));
        let _ = press(&mut p, KeyCode::End);
        std::fs::write(dir.path("a.md"), "needle\n# A\nand more text").unwrap();
        assert!(p.check_file());
        assert_eq!(p.matches.keys().copied().collect::<Vec<_>>(), [0]);
        assert!(screen(&p).contains("> A"), "{:?}", screen(&p));
        std::fs::write(dir.path("a.md"), "no headings").unwrap();
        assert!(p.check_file());
        assert!(screen(&p).contains("no headings") && !screen(&p).contains("Contents"));
    }

    #[test]
    fn files_are_not_watched_unless_asked() {
        let (dir, mut p) = following("old");
        p.follow = false;
        std::fs::write(dir.path("a.md"), "newer").unwrap();
        assert!(!p.check_file());
        assert!(screen(&p).contains("old"));
    }

    #[test]
    fn a_long_path_is_cut_at_the_front_to_leave_room_for_the_rest() {
        let name = format!("/{}/notes.md", "deep/".repeat(20));
        let p = showing(5, vec![file(&name, "x")]);
        let status = p.status();
        assert!(
            status.contains("…") && status.contains("/notes.md  1/1  100%"),
            "{status}"
        );
        assert!(
            visible_width(&p.file_label()) <= usize::from(p.term_width / 2).max(16) + 2,
            "{status}"
        );
        assert_eq!(p.short_name("short.md"), "short.md");
    }

    #[test]
    fn every_line_of_the_key_list_is_indented_alike() {
        for line in KEYS.lines() {
            assert!(line.starts_with("  ") && !line.starts_with("   "), "{line:?}");
        }
    }

    #[test]
    fn a_document_fits_if_it_leaves_a_row_of_the_screen_free() {
        let lines = |n: usize| vec!["x".to_string(); n];
        assert!(fits_screen(&lines(0), 80, 5));
        assert!(fits_screen(&lines(4), 80, 5));
        assert!(!fits_screen(&lines(5), 80, 5));
        // Blank lines take a row, and long ones several.
        assert!(fits_screen(&[String::new(), "x".repeat(20)], 10, 4));
        assert!(!fits_screen(&[String::new(), "x".repeat(21)], 10, 4));
        // Styling takes no room.
        assert!(fits_screen(&[format!("\x1b[1m{}\x1b[0m", "x".repeat(10))], 10, 2));
    }

    #[test]
    fn n_and_p_move_between_files_and_keep_each_place() {
        let mut p = showing(
            5,
            vec![file("a.md", &numbered("a", 10)), file("b.md", &numbered("b", 10))],
        );
        let command = |p: &mut Pager, command: &str| {
            type_in(p, ":");
            type_in(p, command);
            assert!(press(p, KeyCode::Enter).is_continue());
        };
        assert!(screen(&p).contains(" mdview  a.md (1/2)  4/10"), "{:?}", screen(&p));
        let _ = press(&mut p, KeyCode::Down);
        command(&mut p, "n");
        assert!(screen(&p).contains("b.md (2/2)  4/10"), "{:?}", screen(&p));
        assert!(screen(&p).contains("b0") && !screen(&p).contains("a1"));
        let _ = press(&mut p, KeyCode::End);
        command(&mut p, "p");
        assert_eq!((p.current, p.scroll), (0, 1));
        command(&mut p, "n");
        assert_eq!((p.current, p.scroll), (1, 6));
    }

    #[test]
    fn there_is_nothing_before_the_first_file_or_after_the_last() {
        let mut p = showing(5, vec![file("a.md", "a"), file("b.md", "b")]);
        type_in(&mut p, ":p");
        let _ = press(&mut p, KeyCode::Enter);
        assert!(screen(&p).contains("no previous file"));
        // The message lasts until the next key.
        let _ = press(&mut p, KeyCode::Down);
        assert!(screen(&p).contains("a.md (1/2)"));
        for _ in 0..2 {
            type_in(&mut p, ":n");
            let _ = press(&mut p, KeyCode::Enter);
        }
        assert!(screen(&p).contains("no next file"));
        assert_eq!(p.current, 1);
    }

    #[test]
    fn a_single_file_is_named_and_standard_input_is_not() {
        assert!(screen(&showing(5, vec![file("a.md", "x")])).contains(" mdview  a.md  1/1"));
        assert!(screen(&showing(5, vec![piped("x")])).contains(" mdview  1/1"));
    }

    #[test]
    fn an_unknown_command_and_a_notice_show_in_the_status_bar() {
        let mut p = pager();
        p.notify("b.md: No such file".to_string());
        assert!(screen(&p).contains("b.md: No such file"));
        type_in(&mut p, ":wq");
        assert!(press(&mut p, KeyCode::Enter).is_continue());
        assert!(screen(&p).contains("unknown command: wq"));
    }

    /// Runs the event loop on the given events, and after them on none until it stops.
    fn run_on(pager: &mut Pager, received: &Received, events: Vec<TermEvent>, then: impl Fn(&Received)) -> Pause {
        let mut events = events.into_iter();
        let mut waits = 0;
        let next = |_| {
            let event = events.next();
            if event.is_none() {
                waits += 1;
                assert!(waits < 10, "the loop did not stop");
                then(received);
            }
            Ok(event)
        };
        pager.event_loop(&mut Vec::new(), received, next).unwrap()
    }

    #[test]
    fn a_signal_noted_while_waiting_ends_the_event_loop() {
        let received = Received::default();
        assert_eq!(run_on(&mut pager(), &received, Vec::new(), |r| r.note(15)), Pause::Quit);
        assert_eq!(received.ending(), Some(15));
    }

    #[test]
    fn a_signal_comes_before_keys_still_waiting() {
        let received = Received::default();
        received.note(1);
        let mut p = pager();
        let down = TermEvent::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(run_on(&mut p, &received, vec![down], |_| {}), Pause::Quit);
        assert_eq!(p.scroll, 0);
    }

    #[test]
    fn ctrl_z_suspends_in_any_mode_and_continuing_is_noticed() {
        let mut p = pager();
        let slash = TermEvent::Key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        let ctrl_z = TermEvent::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
        let received = Received::default();
        assert_eq!(run_on(&mut p, &received, vec![slash, ctrl_z], |_| {}), Pause::Suspend);
        assert!(matches!(p.mode, Mode::Typing(_)), "what was being typed is kept");
        assert_eq!(
            run_on(&mut p, &received, Vec::new(), |r| r.note(signal_hook::consts::SIGCONT)),
            Pause::Continued
        );
    }
}
