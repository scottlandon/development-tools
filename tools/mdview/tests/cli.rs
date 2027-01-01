//! End-to-end tests: run the built binary the way a user does.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::io::Write;
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_mdview");
const SAMPLE: &str = include_str!("fixtures/sample.md");

fn run(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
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
    assert!(String::from_utf8(help.stdout).unwrap().contains("Usage: mdview < FILE"));
}

#[test]
fn an_unexpected_argument_is_an_error_rather_than_a_wait_on_stdin() {
    let out = run(&["README.md"], "");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("unexpected argument `README.md`")
    );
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
