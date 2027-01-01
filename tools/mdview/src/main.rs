//! mdview: a terminal markdown renderer and pager, for files or standard input.

mod args;
mod background;
mod pager;
mod render;
mod sanitize;
mod search;
mod signals;
mod source;
mod table;
mod theme;
mod wrap;

use args::{Args, Command, Environment, Paging, USAGE};
use crossterm::terminal;
use pager::Pager;
use source::Document;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let result = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::View(args)) => {
            let env = Environment::new(io::stdout().is_terminal(), |name| std::env::var_os(name));
            // The width isn't known yet; this is to complain before waiting on standard input.
            return match args.options(&env, 80) {
                Ok(options) => view(&args, &env, options),
                Err(message) => usage_error(&message),
            };
        }
        Ok(Command::Help) => write!(io::stdout(), "{USAGE}\nKeys in the pager:\n{}", pager::KEYS),
        Ok(Command::Version) => writeln!(io::stdout(), "mdview {}", env!("CARGO_PKG_VERSION")),
        Err(message) => return usage_error(&message),
    };
    exit_code(result, true)
}

/// Success, unless something went wrong. A reader that stops listening is not a mistake.
fn exit_code(result: io::Result<()>, all_read: bool) -> ExitCode {
    match result {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            // Not `eprintln!`, which panics if standard error is a terminal that has gone.
            let _ = writeln!(io::stderr(), "Error: {e}");
            ExitCode::FAILURE
        }
        _ if all_read => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("mdview: {message}\n\n{USAGE}");
    ExitCode::from(2)
}

/// Reads every input and shows those that could be read. Like `cat`, one that can't be is reported
/// and passed over, and the exit status says so at the end.
fn view(args: &Args, env: &Environment, mut options: render::Options) -> ExitCode {
    let inputs = args.inputs();
    let mut documents = Vec::new();
    let mut failures = Vec::new();
    for input in &inputs {
        match source::load(input) {
            Ok(document) => documents.push(document),
            Err(message) => {
                eprintln!("mdview: {message}");
                failures.push(message);
            }
        }
    }
    let all_read = failures.is_empty();
    let unwatchable = |d: &&Document| d.path.as_ref().is_some_and(|p| !p.is_file());
    if args.follow
        && let Some(document) = documents.iter().find(unwatchable)
    {
        eprintln!("mdview: {}: --follow needs a regular file", document.name);
        return ExitCode::FAILURE;
    }
    if documents.is_empty() {
        return ExitCode::FAILURE;
    }
    // Only now that the input has ended is the terminal surely free to be asked about its colour.
    if args.detect_theme(env, &mut options, background::query).is_err() {
        // Ctrl-C, typed while waiting for the answer: the status a shell gives for it.
        return ExitCode::from(130);
    }
    // The pager hides what was just printed, so it repeats the first complaint.
    let notice = failures.into_iter().next();
    match show(args, documents, inputs.len() > 1, notice, options) {
        Ok(Some(signal)) => ExitCode::from(signals::exit_status(signal)),
        Ok(None) => exit_code(Ok(()), all_read),
        Err(e) => exit_code(Err(e), all_read),
    }
}

/// Shows the documents, laid out for the terminal's width rather than the one in `options`.
/// Returns the signal, if one ended the pager.
fn show(
    args: &Args,
    documents: Vec<Document>,
    several: bool,
    notice: Option<String>,
    options: render::Options,
) -> io::Result<Option<i32>> {
    // Some pseudo-terminals report a size of zero, which is as good as not knowing it.
    let (term_width, term_height) = terminal::size()
        .ok()
        .filter(|&(width, _)| width > 0)
        .unwrap_or((80, 24));
    let options = render::Options {
        width: usize::from(term_width),
        ..options
    };

    let paging = args.paging;
    // Like `less -F`: what can be seen at once needs no pager.
    let short = || -> io::Result<bool> {
        let [document] = documents.as_slice() else {
            return Ok(false);
        };
        let lines = render::render_lines(&document.text, &options)?.lines;
        Ok(!several && pager::fits_screen(&lines, term_width, term_height))
    };

    // When piped, stream directly without the pager
    // A file being followed may yet grow past the screen.
    let fits = paging == Paging::Auto && !args.follow && short()?;
    if !io::stdout().is_terminal() || paging == Paging::Never || fits {
        print(&documents, several, &options, &mut io::stdout().lock())?;
        return Ok(None);
    }

    let layout = move |markdown: &str, width| render::render_lines(markdown, &render::Options { width, ..options });
    let mut pager = Pager::new(term_width, term_height, documents, layout)?
        .with_mouse(args.mouse)
        .with_follow(args.follow);
    if let Some(notice) = notice {
        pager.notify(notice);
    }
    pager.run()
}

/// Writes the documents one after another, each under its name when there are several inputs.
fn print(documents: &[Document], several: bool, options: &render::Options, out: &mut impl Write) -> io::Result<()> {
    let (on, off) = if options.color {
        (format!("\x1b[{}m", options.theme.palette().muted), "\x1b[0m")
    } else {
        (String::new(), "")
    };
    for (i, document) in documents.iter().enumerate() {
        if several {
            if i > 0 {
                writeln!(out)?;
            }
            writeln!(out, "{on}==> {} <=={off}", document.name)?;
        }
        render::render(&document.text, options, out)?;
    }
    Ok(())
}
