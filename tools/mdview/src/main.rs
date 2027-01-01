//! mdview: a terminal markdown renderer and pager. Markdown comes in on stdin.

mod pager;
mod render;
mod sanitize;
mod wrap;

use crossterm::terminal;
use pager::Pager;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

const USAGE: &str = "\
Terminal markdown renderer and pager. Reads markdown from standard input.

Usage: mdview < FILE
       COMMAND | mdview

In a terminal it opens a pager: j/k, arrows, PgUp/PgDn, Home/End scroll; q quits.
When standard output is not a terminal, the rendered text is printed instead.

Options:
  -h, --help     Print this help
  -V, --version  Print the version
";

fn main() -> ExitCode {
    let result = match std::env::args_os().nth(1) {
        None => run(),
        Some(arg) => match arg.to_str() {
            Some("-h" | "--help") => io::stdout().write_all(USAGE.as_bytes()),
            Some("-V" | "--version") => writeln!(io::stdout(), "mdview {}", env!("CARGO_PKG_VERSION")),
            _ => {
                eprintln!("mdview: unexpected argument `{}`\n\n{USAGE}", arg.display());
                return ExitCode::from(2);
            }
        },
    };
    match result {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

fn run() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;

    // Some pseudo-terminals report a size of zero, which is as good as not knowing it.
    let (term_width, term_height) = terminal::size()
        .ok()
        .filter(|&(width, _)| width > 0)
        .unwrap_or((80, 24));

    // When piped, stream directly without the pager
    if !io::stdout().is_terminal() {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        render::render(&input, usize::from(term_width), &mut out)?;
        writeln!(out)?;
        return Ok(());
    }

    let layout = move |width| {
        let mut buf: Vec<u8> = Vec::new();
        render::render(&input, width, &mut buf)?;
        Ok(String::from_utf8_lossy(&buf).split('\n').map(str::to_owned).collect())
    };

    Pager::new(term_width, term_height, layout)?.run()
}
