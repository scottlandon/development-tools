//! mdview: a terminal markdown renderer and pager. Markdown comes in on stdin.

mod args;
mod pager;
mod render;
mod sanitize;
mod table;
mod theme;
mod wrap;

use args::{Args, Command, Environment, USAGE};
use crossterm::terminal;
use pager::Pager;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let result = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::View(args)) => run(&args),
        Ok(Command::Help) => io::stdout().write_all(USAGE.as_bytes()),
        Ok(Command::Version) => writeln!(io::stdout(), "mdview {}", env!("CARGO_PKG_VERSION")),
        Err(message) => {
            eprintln!("mdview: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}

fn run(args: &Args) -> io::Result<()> {
    let env = Environment {
        stdout_is_terminal: io::stdout().is_terminal(),
        no_color: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
    };

    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;

    // Some pseudo-terminals report a size of zero, which is as good as not knowing it.
    let (term_width, term_height) = terminal::size()
        .ok()
        .filter(|&(width, _)| width > 0)
        .unwrap_or((80, 24));
    let options = args.options(&env, usize::from(term_width));

    // When piped, stream directly without the pager
    if !env.stdout_is_terminal {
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
