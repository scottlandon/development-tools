mod agg;
mod app;
mod cast;
mod data;
mod demo;
mod pricing;
mod report;
mod scan;
mod text;
mod timeutil;
mod ui;
mod worker;

use agg::Range;
use app::App;
use data::Dataset;
use ratatui_core::terminal::Terminal;
use ratatui_crossterm::CrosstermBackend;
use ratatui_crossterm::crossterm::event::{self, Event};
use ratatui_crossterm::crossterm::execute;
use ratatui_crossterm::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use std::ffi::OsString;
use std::io::{IsTerminal, Stdout, stdout};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use worker::{Msg, Worker};

const HELP: &str = "\
cc-usage — daily Claude Code token usage in your terminal

Read-only: reads Claude Code's transcripts (*.jsonl), writes no files, makes no network connections.

USAGE:
    cc-usage [OPTIONS]

OPTIONS:
    -r, --range <1d|7d|30d|90d|all>   Initial time range (default: 7d)
        --print                       Print a plain-text report and exit (no TUI)
        --days <N>                    With --print: number of days, 1-3650 (default: 14)
        --projects-dir <PATH>         Transcript directory (repeatable; replaces the default locations)
        --refresh <SECS>              Rescan interval, 0.5-3600 (default: 3)
        --theme <NAME>                Colour theme: mainframe (default), amber, catppuccin, daylight
        --color <auto|truecolor|256>  Colour depth (default: auto, from $COLORTERM)
        --demo                        Use synthetic data instead of reading any transcripts
    -h, --help                        Show this help
    -V, --version                     Show version

Inside the TUI press ? for key bindings.
Costs are API-equivalent estimates; built-in prices were last checked {PRICES}.
Fast-mode messages use fast-mode rates; US-only data residency (1.1x) is not modelled.
";

struct Args {
    range: Range,
    print: bool,
    days: i32,
    dirs: Vec<PathBuf>,
    refresh: f64,
    theme: ui::theme::ThemeId,
    truecolor: Option<bool>,
    demo: bool,
}

/// Reads the arguments after the program's name. They are taken as the system gives them and
/// not as `String`s, which would panic on one that is not Unicode; only a directory may be that.
/// What is wrong with one is said with its control characters spelled out.
fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Args, String> {
    let mut a = Args {
        range: Range::Week,
        print: false,
        days: 14,
        dirs: vec![],
        refresh: 3.0,
        theme: ui::theme::ThemeId::default(),
        truecolor: None,
        demo: false,
    };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut path = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        let Some(arg) = arg.to_str() else {
            return Err(format!("unknown argument '{}' (try --help)", text::shown_os(&arg)));
        };
        if arg == "--projects-dir" {
            a.dirs.push(PathBuf::from(path("--projects-dir")?));
            continue;
        }
        let mut val = |name: &str| {
            path(name)?
                .into_string()
                .map_err(|v| format!("{name} value '{}' is not valid UTF-8", text::shown_os(&v)))
        };
        match arg {
            "-h" | "--help" => {
                print!("{}", HELP.replace("{PRICES}", pricing::PRICES_VERIFIED));
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("cc-usage {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-r" | "--range" => {
                a.range = match val("--range")?.as_str() {
                    "1d" | "today" => Range::Today,
                    "7d" | "week" => Range::Week,
                    "30d" | "month" => Range::Month,
                    "90d" | "quarter" => Range::Quarter,
                    "all" => Range::All,
                    other => {
                        let other = text::shown(other);
                        return Err(format!("unknown range '{other}' (use 1d, 7d, 30d, 90d, all)"));
                    }
                }
            }
            "--print" => a.print = true,
            "--days" => {
                a.days = val("--days")?
                    .parse::<i32>()
                    .map_err(|_| "--days needs a number")?
                    .clamp(1, 3650);
            }
            "--refresh" => {
                let secs: f64 = val("--refresh")?.parse().map_err(|_| "--refresh needs a number")?;
                if !secs.is_finite() {
                    return Err("--refresh needs a number".into());
                }
                a.refresh = secs.clamp(0.5, 3600.0);
            }
            "--theme" => {
                let v = val("--theme")?;
                a.theme = ui::theme::ThemeId::parse(&v).ok_or_else(|| {
                    let (v, themes) = (text::shown(&v), ui::theme::ThemeId::list());
                    format!("unknown theme '{v}' (choose from: {themes})")
                })?;
            }
            "--color" => {
                a.truecolor = match val("--color")?.as_str() {
                    "auto" => None,
                    "truecolor" | "24bit" => Some(true),
                    "256" => Some(false),
                    other => {
                        let other = text::shown(other);
                        return Err(format!("unknown --color '{other}' (use auto, truecolor, 256)"));
                    }
                }
            }
            "--demo" => a.demo = true,
            other => return Err(format!("unknown argument '{}' (try --help)", text::shown(other))),
        }
    }
    Ok(a)
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cc-usage: {e}");
            return ExitCode::from(2);
        }
    };
    let roots = if args.dirs.is_empty() {
        scan::default_roots()
    } else {
        args.dirs.clone()
    };
    if roots.is_empty() && !args.demo {
        eprintln!("cc-usage: no transcript directory found (looked for ~/.claude/projects); use --projects-dir");
        return ExitCode::FAILURE;
    }

    if args.print {
        let ds = if args.demo {
            demo::dataset(timeutil::now())
        } else {
            let mut sc = scan::Scanner::new(roots);
            sc.scan();
            Dataset::build(&sc.files)
        };
        print!("{}", report::render(&ds, args.days.max(1), timeutil::today()));
        return ExitCode::SUCCESS;
    }

    // The display is drawn on standard output and sized to it. Without a terminal there, the
    // terminal library would go looking for the size by running `tput`, and cc-usage runs nothing.
    if !std::io::stdout().is_terminal() {
        eprintln!("cc-usage: standard output is not a terminal; use --print for a plain-text report");
        return ExitCode::FAILURE;
    }

    let mut app = App::new(args.range);
    app.theme = args.theme;
    app.truecolor = args.truecolor.unwrap_or_else(ui::theme::detect_truecolor);
    let worker = if args.demo {
        app.roots = vec!["(demo data)".into()];
        app.on_msg(Msg::Data(Arc::new(demo::dataset(timeutil::now()))));
        app.on_msg(Msg::Scanning(false));
        None
    } else {
        app.roots = roots.iter().map(|p| text::shown_os(p.as_os_str())).collect();
        Some(Worker::spawn(roots, Duration::from_secs_f64(args.refresh)))
    };

    let res = init_terminal().and_then(|mut terminal| run(&mut terminal, &mut app, worker.as_ref()));
    restore_terminal();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cc-usage: {e}");
            ExitCode::FAILURE
        }
    }
}

type Tui = Terminal<CrosstermBackend<Stdout>>;

/// Raw mode and the alternate screen, with a panic hook that undoes both before the message prints.
fn init_terminal() -> std::io::Result<Tui> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        hook(info);
    }));
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen)?;
    Terminal::new(CrosstermBackend::new(stdout()))
}

fn restore_terminal() {
    if let Err(e) = disable_raw_mode().and_then(|()| execute!(stdout(), LeaveAlternateScreen)) {
        eprintln!("cc-usage: failed to restore the terminal: {e}");
    }
}

fn run(terminal: &mut Tui, app: &mut App, worker: Option<&Worker>) -> std::io::Result<()> {
    let mut last_tick = Instant::now();
    loop {
        if app.dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            app.dirty = false;
        }
        if event::poll(Duration::from_millis(100))? {
            // Drain bursts (held keys, resize storms) before redrawing once.
            loop {
                match event::read()? {
                    Event::Key(k) => app.on_key(k),
                    Event::Resize(..) => app.dirty = true,
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        if let Some(worker) = worker {
            while let Ok(m) = worker.rx.try_recv() {
                app.on_msg(m);
            }
            if app.rescan_requested {
                app.rescan_requested = false;
                worker.rescan();
            }
        }
        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = Instant::now();
            app.tick();
        }
        if app.quit {
            return Ok(());
        }
    }
}
