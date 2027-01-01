//! The command line, and what it means once the environment has had its say.
//!
//! Parsed by hand: there are few flags, and that keeps the dependencies down. To add one, give
//! [`Args`] a field, match the flag in [`parse`], apply it in [`Args::options`] and describe it in
//! [`USAGE`].

use crate::render;
use std::ffi::OsString;

pub(crate) const USAGE: &str = "\
Terminal markdown renderer and pager. Reads markdown from standard input.

Usage: mdview [OPTIONS] < FILE
       COMMAND | mdview [OPTIONS]

In a terminal it opens a pager: j/k, arrows, PgUp/PgDn, Home/End scroll; q quits.
When standard output is not a terminal, the rendered text is printed instead.

Options:
      --color=WHEN  auto (default), always or never. auto colours only a terminal,
                    and not at all if NO_COLOR is set
  -h, --help        Print this help
  -V, --version     Print the version
";

/// Whether to do something that depends on where the output is going.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum When {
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
            _ => Err(format!("{flag} takes auto, always or never, not `{value}`")),
        }
    }
}

/// The flags given for viewing a document.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Args {
    color: When,
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    View(Args),
    Help,
    Version,
}

/// The parts of the surroundings that change what `auto` means.
#[derive(Default)]
pub(crate) struct Environment {
    pub(crate) stdout_is_terminal: bool,
    /// `NO_COLOR` is set to something.
    pub(crate) no_color: bool,
}

impl Args {
    /// How to render for `width` columns.
    pub(crate) fn options(&self, env: &Environment, width: usize) -> render::Options {
        let color = match self.color {
            When::Always => true,
            When::Never => false,
            When::Auto => env.stdout_is_terminal && !env.no_color,
        };
        render::Options { color, width }
    }
}

/// Reads the arguments that follow the program's name. A flag's value may follow `=` or come next.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut parsed = Args::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let unexpected = || format!("unexpected argument `{}`", arg.display());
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
        match flag {
            "-h" | "--help" if inline.is_none() => return Ok(Command::Help),
            "-V" | "--version" if inline.is_none() => return Ok(Command::Version),
            "--color" => parsed.color = When::parse(flag, &value()?)?,
            _ => return Err(unexpected()),
        }
    }
    Ok(Command::View(parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    fn view(args: &[&str]) -> Args {
        match command(args) {
            Ok(Command::View(args)) => args,
            other => panic!("{args:?} gave {other:?}"),
        }
    }

    fn colored(args: &[&str], stdout_is_terminal: bool, no_color: bool) -> bool {
        let env = Environment {
            stdout_is_terminal,
            no_color,
        };
        view(args).options(&env, 80).color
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
    fn mistakes_are_explained() {
        for (args, message) in [
            (&["--color"][..], "--color needs a value"),
            (&["--color=sometimes"], "not `sometimes`"),
            (&["--color="], "not ``"),
            (&["--colour=never"], "unexpected argument `--colour=never`"),
            (&["--help=me"], "unexpected argument"),
            (&["README.md"], "unexpected argument `README.md`"),
        ] {
            let error = command(args).unwrap_err();
            assert!(error.contains(message), "{args:?}: {error}");
        }
    }
}
