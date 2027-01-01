//! The full-screen pager over rendered lines, laid out again when the terminal changes width.

use crate::render::Rendered;
use crate::source::Document;
use crate::wrap::{truncate, visible_width};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, SetAttribute};
use crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use std::io::{self, Write};
use std::ops::ControlFlow;

/// Raw mode for as long as this lives. Dropping it puts the terminal back, whether the pager
/// returned normally, failed or panicked.
struct TerminalGuard;

impl TerminalGuard {
    fn enable() -> io::Result<Self> {
        enable_raw_mode()?;
        Ok(TerminalGuard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        // Nothing useful to do if restoring fails: we are already on the way out.
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
}

enum Mode {
    Normal,
    Command,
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
    mode: Mode,
    cmd_buf: String,
    /// Shown in the status bar until the next key press.
    message: Option<String>,
}

impl Pager {
    pub(crate) fn new(
        term_width: u16,
        term_height: u16,
        documents: Vec<Document>,
        layout: impl Fn(&str, usize) -> io::Result<Rendered> + 'static,
    ) -> io::Result<Self> {
        let view = match documents.first() {
            Some(document) => layout(&document.text, usize::from(term_width))?,
            None => Rendered::default(),
        };
        Ok(Pager {
            view,
            layout: Box::new(layout),
            places: vec![Place::default(); documents.len()],
            documents,
            current: 0,
            term_width,
            scroll: 0,
            term_height,
            mode: Mode::Normal,
            cmd_buf: String::new(),
            message: None,
        })
    }

    /// Puts `message` in the status bar until a key is pressed.
    pub(crate) fn notify(&mut self, message: String) {
        self.message = Some(message);
    }

    pub(crate) fn run(mut self) -> io::Result<()> {
        // Raw mode and key events go through /dev/tty when stdin is a pipe; crossterm handles that.
        let _restore = TerminalGuard::enable()?;
        let mut out = io::stdout();
        execute!(out, EnterAlternateScreen, Hide)?;
        self.event_loop(&mut out)
    }

    fn event_loop(&mut self, out: &mut impl Write) -> io::Result<()> {
        loop {
            // Refresh size each iteration to handle terminal resizes
            if let Ok((width, height)) = terminal::size() {
                self.resize(width, height)?;
            }

            self.draw(out)?;

            // Anything that isn't a key press (a resize, say) just redraws.
            if let TermEvent::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
                && self.handle_key(key).is_break()
            {
                return Ok(());
            }
        }
    }

    /// Takes on a new terminal size. A new width means new lines, so the view stays the same
    /// fraction of the way through the document, or at its end if that's where it was.
    fn resize(&mut self, width: u16, height: u16) -> io::Result<()> {
        let place = self.place();
        self.term_height = height;
        // Some pseudo-terminals report no width at all; keep the old layout then.
        if width == self.term_width || width == 0 {
            return Ok(());
        }
        self.term_width = width;
        self.relayout()?;
        self.scroll = place.scroll_in(self.view.lines.len()).min(self.max_scroll());
        Ok(())
    }

    /// Lays the current document out again.
    fn relayout(&mut self) -> io::Result<()> {
        if let Some(document) = self.documents.get(self.current) {
            self.view = (self.layout)(&document.text, usize::from(self.term_width))?;
        }
        Ok(())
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
        let code = if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => return ControlFlow::Break(()),
                // What a terminal sends as ^H and ^J.
                KeyCode::Char('h') => KeyCode::Backspace,
                KeyCode::Char('j') => KeyCode::Enter,
                _ => return ControlFlow::Continue(()),
            }
        } else {
            key.code
        };
        self.message = None;

        match self.mode {
            Mode::Normal => self.normal_key(code),
            Mode::Command => self.command_key(code),
        }
    }

    /// The keys that move through the document whatever is being done.
    fn movement_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.scroll_up(1),
            KeyCode::Down => self.scroll_down(1),
            KeyCode::PageUp => self.scroll_up(self.content_rows()),
            KeyCode::PageDown => self.scroll_down(self.content_rows()),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = self.max_scroll(),
            _ => {}
        }
    }

    fn normal_key(&mut self, code: KeyCode) -> ControlFlow<()> {
        match code {
            KeyCode::Char(';' | ':') => self.mode = Mode::Command,
            KeyCode::Char('q') => return ControlFlow::Break(()),
            KeyCode::Char('j') => self.scroll_down(1),
            KeyCode::Char('k') => self.scroll_up(1),
            _ => self.movement_key(code),
        }
        ControlFlow::Continue(())
    }

    fn command_key(&mut self, code: KeyCode) -> ControlFlow<()> {
        match code {
            KeyCode::Char(c) => self.cmd_buf.push(c),
            KeyCode::Backspace => {
                self.cmd_buf.pop();
            }
            KeyCode::Enter => {
                let cmd = self.cmd_buf.trim().to_string();
                self.mode = Mode::Normal;
                self.cmd_buf.clear();
                return self.run_command(&cmd);
            }
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.cmd_buf.clear();
            }
            _ => self.movement_key(code),
        }
        ControlFlow::Continue(())
    }

    fn run_command(&mut self, command: &str) -> ControlFlow<()> {
        match command {
            "q" | "quit" => return ControlFlow::Break(()),
            "n" => self.next_document(),
            "p" => self.previous_document(),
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

    fn scroll_up(&mut self, rows: usize) {
        // `min` too: after the terminal grows, the old position can be past the new end.
        self.scroll = self.scroll.saturating_sub(rows).min(self.max_scroll());
    }

    fn scroll_down(&mut self, rows: usize) {
        self.scroll = self.scroll.saturating_add(rows).min(self.max_scroll());
    }

    fn draw(&self, out: &mut impl Write) -> io::Result<()> {
        // Nothing may pass the right edge: the terminal would wrap it over the next row, or, on
        // the last row, scroll the screen. Only code and the status bar can be that long.
        let width = usize::from(self.term_width);
        for row in 0..self.bar_row() {
            queue!(out, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
            if let Some(line) = self.view.lines.get(self.scroll + usize::from(row)) {
                write!(out, "\x1b[0m{}", truncate(line, width))?;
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
        if let Mode::Command = self.mode {
            return format!(":{}", self.cmd_buf);
        }
        if let Some(message) = &self.message {
            return format!(" {message}");
        }
        let total = self.view.lines.len();
        let end = (self.scroll + self.content_rows()).min(total);
        let pct = (end * 100).checked_div(total).unwrap_or(100);
        format!(
            " mdview  {}{end}/{total}  {pct}%  ; to enter command",
            self.file_label()
        )
    }

    /// The name of the file on screen, and which one it is if there are several.
    fn file_label(&self) -> String {
        let Some(document) = self.documents.get(self.current) else {
            return String::new();
        };
        if self.documents.len() > 1 {
            format!("{} ({}/{})  ", document.name, self.current + 1, self.documents.len())
        } else if document.path.is_some() {
            format!("{}  ", document.name)
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document from standard input.
    fn piped(text: &str) -> Document {
        Document {
            name: "standard input".to_string(),
            text: text.to_string(),
            path: None,
        }
    }

    fn file(name: &str, text: &str) -> Document {
        Document {
            name: name.to_string(),
            path: Some(name.into()),
            ..piped(text)
        }
    }

    fn rendered(lines: Vec<String>) -> Rendered {
        Rendered { lines }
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
        assert!(screen(&p).contains("; to enter command"));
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
}
