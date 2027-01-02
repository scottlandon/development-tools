//! The command line, and what it means once the environment has had its say.
//!
//! Parsed by hand: there are few flags, and that keeps the dependencies down. To add one, give
//! [`Args`] a field, match the flag in [`parse`], apply it in [`Args::options`] and describe it in
//! [`USAGE`].

use crate::background::{self, Interrupted, Rgb};
use crate::render;
use crate::sanitize;
use crate::source;
use crate::theme::{self, ThemeChoice};
use std::ffi::OsString;

pub(crate) const USAGE: &str = "\
Terminal markdown renderer and pager.

Usage: mdview [OPTIONS] [FILE...]
       COMMAND | mdview [OPTIONS]

With no FILE, or for a FILE of -, reads standard input. -- ends the options.

In a terminal it opens a pager: h shows its keys, q quits. A single document
short enough for the screen is printed instead, as it is when standard output is
not a terminal.

Options:
      --color=WHEN  auto (default), always or never. auto colours only a terminal,
                    and not at all if NO_COLOR is set
      --links=WHEN  auto (default), always or never: clickable links (OSC 8), which
                    hide the address. Needs colour. auto turns them off in terminals
                    known not to support them
      --theme=NAME  auto (default), dark, light, solarized-dark or solarized-light.
                    auto is dark or light to suit your terminal's background.
                    MDVIEW_THEME sets it too
      --pager       Open the pager even for a document that fits on the screen
  -P, --no-pager    Never open the pager
      --follow      Show a file in the pager again whenever it is written to
      --mouse       Scroll the pager with the mouse wheel. Selecting text and
                    clicking links then usually need Shift (Option on a Mac)
  -h, --help        Print this help
  -V, --version     Print the version
";

/// Whether to do something that depends on where the output is going.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum When {
    #[default]
    Auto,
    Always,
    Never,
}

impl When {
    fn parse(flag: &str, value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(When::Auto),
            "always" => Ok(When::Always),
            "never" => Ok(When::Never),
            _ => Err(format!(
                "{flag} takes auto, always or never, not `{}`",
                sanitize::line(value)
            )),
        }
    }
}

/// When to open the pager in a terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Paging {
    /// Unless there is a single document that fits on the screen.
    #[default]
    Auto,
    Always,
    Never,
}

/// The files and flags given for viewing documents.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Args {
    color: When,
    links: When,
    theme: Option<ThemeChoice>,
    pub(crate) paging: Paging,
    /// Watch the files for changes.
    pub(crate) follow: bool,
    /// Capture the mouse in the pager.
    pub(crate) mouse: bool,
    files: Vec<OsString>,
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    View(Args),
    Help,
    Version,
}

/// The parts of the surroundings that change what `auto` means.
pub(crate) struct Environment {
    stdout_is_terminal: bool,
    /// `NO_COLOR` is set to something.
    no_color: bool,
    /// The terminal is one that would drop a hyperlink, and its address with it.
    no_hyperlinks: bool,
    /// `MDVIEW_THEME`, if it is set to something.
    theme: Option<OsString>,
    /// `TERM`, empty if unset.
    term: OsString,
    /// `COLORFGBG`, in which some terminals say what their colours are.
    colorfgbg: Option<OsString>,
}

impl Environment {
    /// Reads what matters through `var`, which looks an environment variable up.
    pub(crate) fn new(stdout_is_terminal: bool, var: impl Fn(&str) -> Option<OsString>) -> Self {
        let is_set = |name| var(name).is_some_and(|v| !v.is_empty());
        let term_value = var("TERM").unwrap_or_default();
        let term = term_value.to_string_lossy();
        // Multiplexers only pass links on if configured to.
        let no_hyperlinks = is_set("TMUX")
            || is_set("STY")
            || var("TERM_PROGRAM").is_some_and(|p| p == "Apple_Terminal")
            || matches!(&*term, "dumb" | "linux")
            || term.starts_with("screen")
            || term.starts_with("tmux");
        Environment {
            stdout_is_terminal,
            no_color: is_set("NO_COLOR"),
            no_hyperlinks,
            theme: var("MDVIEW_THEME").filter(|v| !v.is_empty()),
            colorfgbg: var("COLORFGBG"),
            term: term_value,
        }
    }
}

impl Args {
    /// What to read, in order: the files named, or else standard input.
    pub(crate) fn inputs(&self) -> Vec<OsString> {
        if self.files.is_empty() {
            vec![source::STDIN.into()]
        } else {
            self.files.clone()
        }
    }

    /// How to render, or what is wrong with the environment. The width is a stand-in until the
    /// terminal's is asked for.
    pub(crate) fn options(&self, env: &Environment) -> Result<render::Options, String> {
        if self.follow && !env.stdout_is_terminal {
            return Err("--follow needs a terminal on standard output".to_string());
        }
        let color = match self.color {
            When::Always => true,
            When::Never => false,
            When::Auto => env.stdout_is_terminal && !env.no_color,
        };
        // Hyperlinks are escape sequences too, so plain output has none.
        let links = color
            && match self.links {
                When::Always => true,
                When::Never => false,
                When::Auto => env.stdout_is_terminal && !env.no_hyperlinks,
            };
        // `auto` stands as the default theme until `detect_theme`.
        let theme = match self.theme_choice(env)? {
            ThemeChoice::Fixed(theme) => theme,
            ThemeChoice::Auto => theme::Theme::default(),
        };
        Ok(render::Options {
            color,
            links,
            theme,
            width: 80,
        })
    }

    /// The flag's theme, or else the environment's, or else `auto`.
    fn theme_choice(&self, env: &Environment) -> Result<ThemeChoice, String> {
        match (self.theme, &env.theme) {
            (Some(choice), _) => Ok(choice),
            (None, Some(name)) => theme_named("MDVIEW_THEME", &name.to_string_lossy()),
            (None, None) => Ok(ThemeChoice::Auto),
        }
    }

    /// Settles `auto` in `options`, asking the terminal with `query` if need be. It is left dark,
    /// and nothing is asked, unless there is colour to be seen on a terminal.
    ///
    /// Call it once all input has been read: whatever produces it may be using the terminal too.
    pub(crate) fn detect_theme(
        &self,
        env: &Environment,
        options: &mut render::Options,
        query: impl FnOnce() -> Result<Option<Rgb>, Interrupted>,
    ) -> Result<(), Interrupted> {
        if self.theme_choice(env) == Ok(ThemeChoice::Auto) && env.stdout_is_terminal && options.color {
            let colorfgbg = env.colorfgbg.as_deref().and_then(|v| v.to_str());
            options.theme = background::theme(&env.term.to_string_lossy(), colorfgbg, query)?;
        }
        Ok(())
    }
}

/// The theme called `name`, which `source`, a flag or a variable, asked for.
fn theme_named(source: &str, name: &str) -> Result<ThemeChoice, String> {
    // The name may be anything at all, and it is a terminal that the complaint is printed to.
    ThemeChoice::from_name(name)
        .ok_or_else(|| format!("{source} takes {}, not `{}`", theme::NAMES, sanitize::line(name)))
}

/// Reads the arguments that follow the program's name. A flag's value may follow `=` or come next.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut parsed = Args::default();
    let mut args = args.into_iter();
    let mut files_only = false;
    while let Some(arg) = args.next() {
        // A lone `-` is standard input, and a file name need not be UTF-8.
        if files_only || arg.len() < 2 || !arg.as_encoded_bytes().starts_with(b"-") {
            parsed.files.push(arg);
            continue;
        }
        if arg == "--" {
            files_only = true;
            continue;
        }
        // A file whose name starts with `-`, found by a `*`, ends up here: its name may be anything.
        let unexpected = || format!("unexpected argument `{}`", sanitize::name(&arg));
        let text = arg.to_str().ok_or_else(unexpected)?;
        let (flag, inline) = match text.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (text, None),
        };
        let mut value = || {
            inline
                .map(str::to_owned)
                .or_else(|| args.next().and_then(|v| v.into_string().ok()))
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        // A flag that takes no value must not be given one.
        match (flag, inline) {
            ("--pager", None) => parsed.paging = Paging::Always,
            ("-P" | "--no-pager", None) => parsed.paging = Paging::Never,
            ("--follow", None) => parsed.follow = true,
            ("--mouse", None) => parsed.mouse = true,
            ("-h" | "--help", None) => return Ok(Command::Help),
            ("-V" | "--version", None) => return Ok(Command::Version),
            ("--color", _) => parsed.color = When::parse(flag, &value()?)?,
            ("--links", _) => parsed.links = When::parse(flag, &value()?)?,
            ("--theme", _) => parsed.theme = Some(theme_named(flag, &value()?)?),
            _ => return Err(unexpected()),
        }
    }
    if parsed.follow && parsed.inputs().iter().any(|input| input == source::STDIN) {
        return Err("--follow needs a file: standard input cannot be watched".to_string());
    }
    if parsed.follow && parsed.paging == Paging::Never {
        return Err("--follow needs the pager, which --no-pager turns off".to_string());
    }
    Ok(Command::View(parsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn command(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    fn view(args: &[&str]) -> Args {
        match command(args) {
            Ok(Command::View(args)) => args,
            other => panic!("{args:?} gave {other:?}"),
        }
    }

    fn environment(stdout_is_terminal: bool, vars: &[(&str, &str)]) -> Environment {
        Environment::new(stdout_is_terminal, |name| {
            vars.iter().find(|(n, _)| *n == name).map(|(_, v)| OsString::from(v))
        })
    }

    fn colored(args: &[&str], stdout_is_terminal: bool, no_color: bool) -> bool {
        let vars: &[_] = if no_color { &[("NO_COLOR", "1")] } else { &[] };
        options(args, &environment(stdout_is_terminal, vars)).color
    }

    fn options(args: &[&str], env: &Environment) -> render::Options {
        view(args).options(env).unwrap()
    }

    fn linked(args: &[&str], stdout_is_terminal: bool, vars: &[(&str, &str)]) -> bool {
        options(args, &environment(stdout_is_terminal, vars)).links
    }

    #[test]
    fn the_theme_comes_from_the_flag_then_the_environment() {
        let theme = |args, vars: &[_]| options(args, &environment(true, vars)).theme;
        assert_eq!(theme(&[], &[]), Theme::Dark);
        assert_eq!(theme(&[], &[("MDVIEW_THEME", "light")]), Theme::Light);
        assert_eq!(theme(&[], &[("MDVIEW_THEME", "")]), Theme::Dark);
        assert_eq!(theme(&["--theme=dark"], &[("MDVIEW_THEME", "light")]), Theme::Dark);
        assert_eq!(theme(&["--theme", "light"], &[("MDVIEW_THEME", "junk")]), Theme::Light);
        assert_eq!(
            theme(&[], &[("MDVIEW_THEME", "solarized-light")]),
            Theme::SolarizedLight
        );
        assert_eq!(theme(&["--theme=solarized-dark"], &[]), Theme::SolarizedDark);

        let env = environment(true, &[("MDVIEW_THEME", "solarized")]);
        let error = view(&[]).options(&env).err().unwrap();
        assert!(error.contains("MDVIEW_THEME") && error.contains("solarized"), "{error}");
    }

    /// The theme in the end, and whether the terminal was asked, when it would say it is white.
    fn detected(args: &[&str], stdout_is_terminal: bool, vars: &[(&str, &str)]) -> (Theme, bool) {
        let env = environment(stdout_is_terminal, vars);
        let mut options = options(args, &env);
        let mut asked = false;
        view(args)
            .detect_theme(&env, &mut options, || {
                asked = true;
                Ok(Some(Rgb([1.0; 3])))
            })
            .unwrap();
        (options.theme, asked)
    }

    #[test]
    fn auto_is_the_default_and_asks_a_terminal_that_shows_colour() {
        for (args, vars) in [
            (&[][..], &[][..]),
            (&["--theme=auto"], &[]),
            (&[], &[("MDVIEW_THEME", "auto")]),
            // The flag wins over the variable, whatever is in it.
            (&["--theme=auto"], &[("MDVIEW_THEME", "dark")]),
        ] {
            assert_eq!(detected(args, true, vars), (Theme::Light, true), "{args:?} {vars:?}");
        }
    }

    #[test]
    fn auto_does_not_ask_when_there_is_nothing_to_colour_or_no_terminal() {
        // Nor does it go by COLORFGBG then.
        let light = ("COLORFGBG", "0;15");
        for (args, stdout_is_terminal, vars) in [
            (&[][..], false, &[light][..]),
            (&["--color=always"], false, &[light]),
            (&["--color=never"], true, &[light]),
            (&[], true, &[light, ("NO_COLOR", "1")]),
        ] {
            let found = detected(args, stdout_is_terminal, vars);
            assert_eq!(found, (Theme::Dark, false), "{args:?} {vars:?}");
        }
    }

    #[test]
    fn a_named_theme_is_not_second_guessed() {
        assert_eq!(detected(&["--theme=dark"], true, &[]), (Theme::Dark, false));
        let vars = [("MDVIEW_THEME", "solarized-dark")];
        assert_eq!(detected(&[], true, &vars), (Theme::SolarizedDark, false));
        assert_eq!(
            detected(&["--theme=solarized-light"], true, &vars),
            (Theme::SolarizedLight, false)
        );
    }

    #[test]
    fn a_terminal_that_cannot_be_asked_leaves_it_to_colorfgbg() {
        for term in ["dumb", "linux"] {
            let vars = [("TERM", term), ("COLORFGBG", "0;15")];
            assert_eq!(detected(&[], true, &vars), (Theme::Light, false), "{term}");
        }
    }

    #[test]
    fn an_empty_no_color_does_not_count() {
        assert!(options(&[], &environment(true, &[("NO_COLOR", "")])).color);
    }

    #[test]
    fn auto_links_need_colour_and_a_terminal_that_can_show_them() {
        assert!(linked(&[], true, &[("TERM", "xterm-256color")]));
        assert!(!linked(&[], false, &[]));
        assert!(!linked(&[], true, &[("NO_COLOR", "1")]));
        for var in [
            ("TERM", "dumb"),
            ("TERM", "linux"),
            ("TERM", "screen-256color"),
            ("TERM", "tmux-256color"),
            ("TMUX", "/tmp/x"),
            ("STY", "1.x"),
            ("TERM_PROGRAM", "Apple_Terminal"),
        ] {
            assert!(!linked(&[], true, &[var]), "{var:?}");
            assert!(linked(&["--links=always"], true, &[var]), "{var:?}");
        }
    }

    #[test]
    fn links_can_be_forced_either_way_but_not_into_plain_output() {
        assert!(linked(&["--color=always", "--links", "always"], false, &[]));
        assert!(!linked(&["--links=never"], true, &[]));
        assert!(!linked(&["--links=always"], false, &[]));
        assert!(!linked(&["--links=always", "--color=never"], true, &[]));
    }

    #[test]
    fn a_value_may_follow_an_equals_sign_or_come_next() {
        assert_eq!(view(&["--color=always"]), view(&["--color", "always"]));
        assert_eq!(view(&["--color=never"]).color, When::Never);
        // The last one wins.
        assert_eq!(view(&["--color=never", "--color=auto"]), Args::default());
    }

    #[test]
    fn auto_colours_only_a_terminal_without_no_color() {
        for args in [&[][..], &["--color=auto"]] {
            assert!(colored(args, true, false));
            assert!(!colored(args, false, false));
            assert!(!colored(args, true, true));
        }
    }

    #[test]
    fn the_flag_overrides_the_terminal_and_no_color() {
        assert!(colored(&["--color=always"], false, true));
        assert!(!colored(&["--color=never"], true, false));
    }

    #[test]
    fn help_and_version_are_recognised() {
        assert_eq!(command(&["--color=never", "-h"]), Ok(Command::Help));
        assert_eq!(command(&["--version"]), Ok(Command::Version));
    }

    #[test]
    fn paging_is_automatic_until_a_flag_says_otherwise() {
        assert_eq!(view(&[]).paging, Paging::Auto);
        assert_eq!(view(&["--pager"]).paging, Paging::Always);
        assert_eq!(view(&["--no-pager"]).paging, Paging::Never);
        assert_eq!(view(&["-P"]).paging, Paging::Never);
        // The last one wins.
        assert_eq!(view(&["-P", "--pager"]).paging, Paging::Always);
        assert!(command(&["--pager=yes"]).is_err());
        assert!(!view(&[]).mouse);
        assert!(view(&["--mouse"]).mouse);
    }

    #[test]
    fn following_needs_files_the_pager_and_a_terminal() {
        assert!(view(&["--follow", "a.md", "b.md"]).follow);
        for (args, message) in [
            (&["--follow"][..], "standard input"),
            (&["--follow", "-"], "standard input"),
            (&["a.md", "-", "--follow"], "standard input"),
            (&["--follow", "a.md", "-P"], "--no-pager"),
            (&["--follow=yes", "a.md"], "unexpected argument"),
        ] {
            let error = command(args).unwrap_err();
            assert!(error.contains(message), "{args:?}: {error}");
        }
        let follow = view(&["--follow", "a.md"]);
        assert!(follow.options(&environment(true, &[])).is_ok());
        let error = follow.options(&environment(false, &[])).err().unwrap();
        assert!(error.contains("terminal"), "{error}");
    }

    #[test]
    fn everything_else_names_a_file() {
        let inputs = |args| view(args).inputs();
        assert_eq!(inputs(&[]), ["-"]);
        assert_eq!(inputs(&["a.md", "--color=never", "-", "b.md"]), ["a.md", "-", "b.md"]);
        assert_eq!(inputs(&["--theme", "light", "a=b"]), ["a=b"]);
        assert_eq!(inputs(&["--", "-x", "--help", "--"]), ["-x", "--help", "--"]);
    }

    #[test]
    fn mistakes_are_explained() {
        for (args, message) in [
            (&["--color"][..], "--color needs a value"),
            (&["--color=sometimes"], "not `sometimes`"),
            (&["--color="], "not ``"),
            (&["--colour=never"], "unexpected argument `--colour=never`"),
            (&["--theme=blue"], "not `blue`"),
            (&["--help=me"], "unexpected argument"),
            (&["-x"], "unexpected argument `-x`"),
        ] {
            let error = command(args).unwrap_err();
            assert!(error.contains(message), "{args:?}: {error}");
        }
    }

    /// A usage error is printed to the terminal, so it must not carry anything the terminal would act on.
    #[test]
    fn a_mistake_is_repeated_without_its_control_characters() {
        let title = "\x1b]0;PWN\x07";
        for (args, message) in [
            // A file of this name, found by `*.md`.
            (vec![format!("-x{title}.md")], "unexpected argument `-x^[]0;PWN^G.md`"),
            (vec![format!("--color={title}")], "not `^[]0;PWN^G`"),
            (vec!["--links".to_string(), title.to_string()], "not `^[]0;PWN^G`"),
            (vec![format!("--theme={title}\u{9b}2J")], "not `^[]0;PWN^G<9B>2J`"),
        ] {
            let error = parse(args.iter().map(OsString::from)).unwrap_err();
            assert!(error.contains(message), "{args:?}: {error:?}");
            assert!(!error.contains(char::is_control), "{args:?}: {error:?}");
        }

        let env = environment(true, &[("MDVIEW_THEME", title)]);
        let error = view(&[]).options(&env).err().unwrap();
        assert!(
            error.contains("MDVIEW_THEME takes") && error.contains("not `^[]0;PWN^G`"),
            "{error:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_flag_that_is_not_text_is_named_as_well_as_it_can_be() {
        use std::os::unix::ffi::OsStringExt;
        let error = parse([OsString::from_vec(b"--\xff\x1b[2J".to_vec())]).unwrap_err();
        assert_eq!(error, "unexpected argument `--\u{fffd}^[[2J`");
    }
}
