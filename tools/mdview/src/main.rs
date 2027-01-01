//! mdview: a terminal markdown renderer and pager. Markdown comes in on stdin.

mod args;
mod pager;
mod render;
mod sanitize;
mod table;
mod theme;
mod wrap;

use args::{Command, Environment, USAGE};
use crossterm::terminal;
use pager::Pager;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let result = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::View(args)) => {
            let env = Environment::new(io::stdout().is_terminal(), |name| std::env::var_os(name));
            // The width isn't known yet; this is to complain before waiting on standard input.
            match args.options(&env, 80) {
                Ok(options) => run(options),
                Err(message) => return usage_error(&message),
            }
        }
        Ok(Command::Help) => io::stdout().write_all(USAGE.as_bytes()),
        Ok(Command::Version) => writeln!(io::stdout(), "mdview {}", env!("CARGO_PKG_VERSION")),
        Err(message) => return usage_error(&message),
    };
    match result {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("mdview: {message}\n\n{USAGE}");
    ExitCode::from(2)
}

/// Shows the markdown on standard input, laid out for the terminal's width rather than the one in
/// `options`.
fn run(options: render::Options) -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;

    // Some pseudo-terminals report a size of zero, which is as good as not knowing it.
    let (term_width, term_height) = terminal::size()
        .ok()
        .filter(|&(width, _)| width > 0)
        .unwrap_or((80, 24));
    let options = render::Options {
        width: usize::from(term_width),
        ..options
    };

    // When piped, stream directly without the pager
    if !io::stdout().is_terminal() {
        let stdout = io::stdout();
        let mut out = stdout.lock();
        return render::render(&input, &options, &mut out);
    }

    let layout = move |width| {
        let mut buf: Vec<u8> = Vec::new();
        render::render(&input, &render::Options { width, ..options }, &mut buf)?;
        Ok(String::from_utf8_lossy(&buf).lines().map(str::to_owned).collect())
    };

    Pager::new(term_width, term_height, layout)?.run()
}
