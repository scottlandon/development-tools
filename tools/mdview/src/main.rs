//! mdview: a terminal markdown renderer and pager. Markdown comes in on stdin.

mod pager;
mod render;

use crossterm::terminal;
use pager::Pager;
use std::io::{self, IsTerminal, Read, Write};

fn main() {
    if let Err(e) = run()
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;

    let (term_width, term_height) = terminal::size().unwrap_or((80, 24));
    let term_width = usize::from(term_width);

    // When piped, stream directly without the pager
    if !io::stdout().is_terminal() {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        render::render(&input, term_width, &mut out)?;
        writeln!(out)?;
        return Ok(());
    }

    let mut buf: Vec<u8> = Vec::new();
    render::render(&input, term_width, &mut buf)?;

    let content = String::from_utf8_lossy(&buf);
    let lines: Vec<String> = content.split('\n').map(str::to_owned).collect();

    Pager::new(lines, term_height).run()
}
