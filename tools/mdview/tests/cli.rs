//! End-to-end tests: run the built binary the way a user does.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::io::Write;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_mdview");
const SAMPLE: &str = include_str!("fixtures/sample.md");

fn run(args: &[&str], stdin: &str) -> Output {
    run_with(args, &[], stdin)
}

/// `run` with some environment variables set, and none of the developer's own that mdview reads.
fn run_with(args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .env_remove("NO_COLOR")
        .env_remove("MDVIEW_THEME")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Ignore a broken pipe: the flags that don't read stdin may have exited already.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn prints_without_a_pager_when_stdout_is_not_a_terminal() {
    let out = run(&[], SAMPLE);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for expected in ["# WELCOME TO MDVIEW", "• First item", "☑ Parse markdown", "println!"] {
        assert!(text.contains(expected), "missing {expected:?} in {text:?}");
    }
    assert!(!text.contains("\x1b[?1049h"), "entered the alternate screen");
    assert!(!text.contains("to enter command"), "drew the pager's status bar");
}

fn printed(args: &[&str], env: &[(&str, &str)]) -> String {
    let out = run_with(args, env, SAMPLE);
    assert!(out.status.success(), "{args:?} {env:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn colour_follows_the_flag_then_no_color_then_the_terminal() {
    // Piped, so `auto` is plain.
    let plain = printed(&[], &[]);
    assert!(!plain.contains('\x1b'), "{plain:?}");
    assert_eq!(printed(&["--color=auto"], &[]), plain);
    assert_eq!(printed(&["--color=never"], &[]), plain);
    assert_eq!(printed(&["--color", "never"], &[]), plain);
    assert_eq!(printed(&[], &[("NO_COLOR", "1")]), plain);

    let colored = printed(&["--color=always"], &[]);
    assert!(colored.contains("\x1b["), "{colored:?}");
    assert_eq!(printed(&["--color", "always"], &[]), colored);
    // The flag is a clearer wish than the variable.
    assert_eq!(printed(&["--color=always"], &[("NO_COLOR", "1")]), colored);
}

#[test]
fn links_are_clickable_only_when_asked_for_or_on_a_terminal() {
    let piped = printed(&["--color=always"], &[]);
    assert!(!piped.contains("\x1b]8;"), "{piped:?}");
    let forced = printed(&["--color=always", "--links=always"], &[]);
    assert!(forced.contains(";https://example.com\x1b\\"), "{forced:?}");
    // Plain output has no escape sequences, whatever else is asked.
    assert!(!printed(&["--links=always"], &[]).contains('\x1b'));
}

#[test]
fn the_theme_is_chosen_by_flag_or_environment() {
    let dark = printed(&["--color=always"], &[]);
    let light = printed(&["--color=always", "--theme=light"], &[]);
    assert_ne!(dark, light);
    assert_eq!(printed(&["--color=always"], &[("MDVIEW_THEME", "light")]), light);
    assert_eq!(
        printed(&["--color=always", "--theme", "dark"], &[("MDVIEW_THEME", "light")]),
        dark
    );

    let out = run_with(&[], &[("MDVIEW_THEME", "blue")], SAMPLE);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("MDVIEW_THEME"));
}

#[test]
fn a_bad_flag_value_is_a_usage_error() {
    for args in [
        &["--color=sometimes"][..],
        &["--color"],
        &["--colour=never"],
        &["--links=maybe"],
        &["--theme=blue"],
    ] {
        let out = run(args, SAMPLE);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert!(String::from_utf8_lossy(&out.stderr).contains("Usage:"), "{args:?}");
    }
}

#[test]
fn version_and_help() {
    let version = run(&["--version"], "");
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8(version.stdout).unwrap(),
        format!("mdview {}\n", env!("CARGO_PKG_VERSION"))
    );

    let help = run(&["-h"], "");
    assert!(help.status.success());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("Usage: mdview [OPTIONS] [FILE...]")
    );
}

#[test]
fn an_unexpected_argument_is_an_error_rather_than_a_wait_on_stdin() {
    let out = run(&["--nosuch"], "");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("unexpected argument `--nosuch`")
    );
}

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sample.md");
const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/README.md");

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_file_named_on_the_command_line_is_shown_like_standard_input() {
    let piped = printed(&[], &[]);
    let named = run(&[FIXTURE], "");
    assert!(named.status.success(), "{named:?}");
    assert_eq!(stdout(&named), piped);
    // `-` is standard input, which is not read when only files are named.
    assert_eq!(stdout(&run(&["-"], SAMPLE)), piped);
    assert_eq!(stdout(&run(&[FIXTURE], "# ignored")), piped);
}

#[test]
fn several_inputs_are_printed_in_order_under_their_names() {
    let out = run(&[FIXTURE, "-", README], "from the pipe");
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    let sample = printed(&[], &[]);
    let start =
        format!("==> {FIXTURE} <==\n{sample}\n==> standard input <==\nfrom the pipe\n\n==> {README} <==\n# MDVIEW\n");
    assert!(text.starts_with(&start), "{text}");
    assert!(!text.contains('\x1b'), "{text:?}");
}

#[test]
fn a_missing_file_or_a_directory_is_reported_and_the_rest_shown() {
    let directory = env!("CARGO_MANIFEST_DIR");
    for (bad, reason) in [("no-such-file.md", "No such file"), (directory, "is a directory")] {
        let alone = run(&[bad], "");
        assert_eq!(alone.status.code(), Some(1), "{alone:?}");
        assert_eq!(stdout(&alone), "");
        let error = stderr(&alone);
        assert!(
            error.starts_with(&format!("mdview: {bad}: ")) && error.contains(reason),
            "{error}"
        );

        let among = run(&[bad, FIXTURE], "");
        assert_eq!(among.status.code(), Some(1), "{among:?}");
        assert!(stdout(&among).contains("# WELCOME TO MDVIEW"), "{among:?}");
        assert!(stderr(&among).contains(reason), "{among:?}");
    }
}

/// The markdown arrives on stdin, so the pager has to take its keys from the terminal instead.
/// crossterm's default event reader cannot do that on macOS, which this would catch.
#[cfg(target_os = "macos")]
#[test]
fn the_pager_reads_keys_from_the_terminal_when_stdin_is_a_pipe() {
    use std::time::Duration;

    let attempt = || {
        let mut child = Command::new("script")
            .args(["-q", "/dev/null", "sh", "-c"])
            .arg(format!(
                "stty rows 12 cols 60; seq -f '- item%g' 1 60 | '{BIN}'; status=$?; stty -a; exit $status"
            ))
            .env_clear()
            .env("TERM", "xterm-256color")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut keys = child.stdin.take().unwrap();
        // End, then q, each given time to arrive on its own.
        for key in [&b"\x1b[F"[..], b"q"] {
            std::thread::sleep(Duration::from_millis(600));
            // A pager that already gave up closes the pipe; the screen below says why.
            let _ = keys.write_all(key).and_then(|()| keys.flush());
        }
        std::thread::sleep(Duration::from_millis(600));
        // A pager that never saw the q would otherwise hang the test run.
        let exited = child.try_wait().unwrap().is_some();
        if !exited {
            child.kill().unwrap();
        }
        drop(keys);
        let out = child.wait_with_output().unwrap();
        (
            exited && out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };

    // A loaded machine can be slow to start the pager; allow a couple of tries before failing.
    let mut last = String::new();
    for _ in 0..3 {
        let (ok, screen) = attempt();
        let entered = screen.contains("\x1b[?1049h");
        let left = screen.contains("\x1b[?1049l");
        let scrolled = screen.contains("item60") && screen.contains("100%");
        let restored = screen.contains("icanon") && !screen.contains("-icanon");
        if ok && entered && left && scrolled && restored {
            return;
        }
        last = format!("ok={ok} entered={entered} left={left} scrolled={scrolled} restored={restored}\n{screen:?}");
    }
    panic!("pager session didn't look right:\n{last}");
}
