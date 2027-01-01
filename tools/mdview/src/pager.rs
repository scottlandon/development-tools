//! The full-screen pager over already-rendered lines.

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::style::{Attribute, SetAttribute};
use crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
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

pub(crate) struct Pager {
    lines: Vec<String>,
    scroll: usize,
    term_height: u16,
    mode: Mode,
    cmd_buf: String,
}

impl Pager {
    pub(crate) fn new(lines: Vec<String>, term_height: u16) -> Self {
        Pager {
            lines,
            scroll: 0,
            term_height,
            mode: Mode::Normal,
            cmd_buf: String::new(),
        }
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
            if let Ok((_, height)) = terminal::size() {
                self.term_height = height;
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

        match code {
            KeyCode::Up => self.scroll_up(1),
            KeyCode::Down => self.scroll_down(1),
            KeyCode::PageUp => self.scroll_up(self.content_rows()),
            KeyCode::PageDown => self.scroll_down(self.content_rows()),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = self.max_scroll(),
            _ => match self.mode {
                Mode::Normal => match code {
                    KeyCode::Char(';') => self.mode = Mode::Command,
                    KeyCode::Char('q') => return ControlFlow::Break(()),
                    KeyCode::Char('j') => self.scroll_down(1),
                    KeyCode::Char('k') => self.scroll_up(1),
                    _ => {}
                },
                Mode::Command => match code {
                    KeyCode::Char(c) => self.cmd_buf.push(c),
                    KeyCode::Backspace => {
                        self.cmd_buf.pop();
                    }
                    KeyCode::Enter => {
                        let cmd = self.cmd_buf.trim().to_string();
                        self.mode = Mode::Normal;
                        self.cmd_buf.clear();
                        if cmd == "q" || cmd == "quit" {
                            return ControlFlow::Break(());
                        }
                    }
                    KeyCode::Esc => {
                        self.mode = Mode::Normal;
                        self.cmd_buf.clear();
                    }
                    _ => {}
                },
            },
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
        self.lines.len().saturating_sub(self.content_rows())
    }

    fn scroll_up(&mut self, rows: usize) {
        // `min` too: after the terminal grows, the old position can be past the new end.
        self.scroll = self.scroll.saturating_sub(rows).min(self.max_scroll());
    }

    fn scroll_down(&mut self, rows: usize) {
        self.scroll = self.scroll.saturating_add(rows).min(self.max_scroll());
    }

    fn draw(&self, out: &mut impl Write) -> io::Result<()> {
        for row in 0..self.bar_row() {
            execute!(out, MoveTo(0, row), Clear(ClearType::CurrentLine))?;
            if let Some(line) = self.lines.get(self.scroll + usize::from(row)) {
                write!(out, "\x1b[0m{line}")?;
            }
        }

        execute!(out, MoveTo(0, self.bar_row()), Clear(ClearType::CurrentLine))?;
        execute!(out, SetAttribute(Attribute::Reverse))?;
        match self.mode {
            Mode::Command => write!(out, ":{}", self.cmd_buf)?,
            Mode::Normal => {
                let end = (self.scroll + self.content_rows()).min(self.lines.len());
                let pct = (end * 100).checked_div(self.lines.len()).unwrap_or(100);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten lines in a five-row terminal: four rows of content and the status bar.
    fn pager() -> Pager {
        Pager::new((0..10).map(|n| format!("line{n}")).collect(), 5)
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
        assert!(screen(&Pager::new(Vec::new(), 5)).contains("0/0  100%"));
    }
}
