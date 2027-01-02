//! End-to-end tests of `--theme`: the names it takes, and how `auto` asks a terminal its colour.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::io::Write;
use std::process::{Command, Output, Stdio};
// Only the pseudo-terminal tests, which need macOS's `script`, read output as it arrives.
#[cfg(target_os = "macos")]
use std::{io::Read, sync::mpsc};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_mdview");
const DOCUMENT: &str = "# Title\n\nSome `code`.\n\n---\n";
/// OSC 11, as far as any terminator.
const QUESTION: &str = "\x1b]11";

/// The binary run with pipes, which must finish without waiting for anything.
fn run(args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut child = Command::new(BIN)
        .args(args)
        .env_remove("NO_COLOR")
        .env_remove("MDVIEW_THEME")
        .env("TERM", "xterm-256color")
        // Would make `auto` light, if it went by this for a pipe.
        .env("COLORFGBG", "0;15")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Ignore a broken pipe: a usage error may have exited already.
    let _ = child.stdin.take().unwrap().write_all(DOCUMENT.as_bytes());
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "{args:?} {env:?} hung");
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

fn printed(args: &[&str], env: &[(&str, &str)]) -> String {
    let out = run(args, env);
    assert!(out.status.success(), "{args:?} {env:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn every_theme_is_taken_by_flag_and_by_variable() {
    for (name, heading) in [
        ("dark", "38;5;13"),
        ("light", "38;5;90"),
        ("solarized-dark", "38;2;211;54;130"),
        ("solarized-light", "38;2;211;54;130"),
        // A pipe can't be asked.
        ("auto", "38;5;13"),
    ] {
        let flagged = printed(&["--color=always", &format!("--theme={name}")], &[]);
        assert!(
            flagged.contains(&format!("\x1b[1;{heading}mTitle")),
            "{name}: {flagged:?}"
        );
        assert_eq!(printed(&["--color=always"], &[("MDVIEW_THEME", name)]), flagged);
    }
    // The flag wins over the variable.
    assert_eq!(
        printed(&["--color=always", "--theme", "dark"], &[("MDVIEW_THEME", "light")]),
        printed(&["--color=always"], &[])
    );
    assert_ne!(
        printed(&["--color=always", "--theme=solarized-dark"], &[]),
        printed(&["--color=always", "--theme=solarized-light"], &[])
    );
}

#[test]
fn an_unknown_theme_is_a_usage_error_that_lists_them() {
    for (args, env) in [
        (&["--theme=solarized"][..], &[][..]),
        (&["--theme", "Dark"], &[]),
        (&["--theme="], &[]),
        (&[], &[("MDVIEW_THEME", "blue")]),
    ] {
        let out = run(args, env);
        assert_eq!(out.status.code(), Some(2), "{args:?} {env:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        let source = if env.is_empty() { "--theme" } else { "MDVIEW_THEME" };
        assert!(
            error.contains(&format!("{source} takes")) && error.contains("Usage:"),
            "{error}"
        );
        assert!(
            error.contains("takes auto, dark, light, solarized-dark or solarized-light"),
            "{error}"
        );
    }
}

#[test]
fn nothing_is_asked_when_the_output_is_a_pipe() {
    for args in [&[][..], &["--theme=auto"], &["--color=always"], &["--color=never"]] {
        let text = printed(args, &[]);
        assert!(!text.contains(QUESTION), "{args:?}: {text:?}");
    }
}

/// The terminal's side of a pseudo-terminal: `sh` runs `command` in it, and `answer` is typed back
/// when the question is seen. `early` is typed as soon as `sh` says it is ready.
#[cfg(target_os = "macos")]
struct Terminal<'a> {
    command: String,
    env: &'a [(&'a str, &'a str)],
    early: &'a [u8],
    answer: &'a [u8],
}

#[cfg(target_os = "macos")]
impl Terminal<'_> {
    fn new(command: impl Into<String>) -> Self {
        Terminal {
            command: command.into(),
            env: &[],
            early: b"",
            answer: b"",
        }
    }

    /// Everything shown, once `sh` has ended. It says `MODE-KEPT` if the terminal mode is the one it
    /// started with, but for `pendin`, which macOS sets itself when line editing is turned back on.
    fn run(&self) -> String {
        let script = format!(
            "stty rows 20 cols 60; mode() {{ stty -a | tr -s ' \\t' '\\n' | grep -v pendin; }}; \
             before=$(mode); echo READY; {}; [ \"$(mode)\" = \"$before\" ] && echo MODE-KEPT",
            self.command
        );
        let mut child = Command::new("script")
            .args(["-q", "/dev/null", "sh", "-c", &script])
            .env_clear()
            .env("TERM", "xterm-256color")
            .env("PATH", "/usr/bin:/bin")
            .envs(self.env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let (sender, chunks) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = output.read(&mut chunk) {
                if sender.send(chunk[..n].to_vec()).is_err() {
                    break;
                }
            }
        });

        let mut screen = Vec::new();
        let (mut typed_early, mut answered) = (false, false);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match chunks.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(chunk) => screen.extend(chunk),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    child.kill().unwrap();
                    panic!("still running: {:?}", String::from_utf8_lossy(&screen));
                }
            }
            let seen = String::from_utf8_lossy(&screen);
            if !typed_early && seen.contains("READY") {
                typed_early = true;
                input.write_all(self.early).unwrap();
            }
            if !answered && seen.contains("\x1b]11;?\x07\x1b[c") {
                answered = true;
                input.write_all(self.answer).unwrap();
            }
        }
        drop(input);
        reader.join().unwrap();
        child.wait().unwrap();
        String::from_utf8_lossy(&screen).into_owned()
    }

    /// [`Self::run`] until what it showed has `wanted`, as a loaded machine may answer too late.
    fn run_until(&self, wanted: &str) -> String {
        let mut screen = self.run();
        for _ in 0..2 {
            if screen.contains(wanted) {
                break;
            }
            screen = self.run();
        }
        screen
    }
}

#[cfg(target_os = "macos")]
const WHITE: &[u8] = b"\x1b]11;rgb:ffff/ffff/ffff\x07\x1b[?62;22c";
#[cfg(target_os = "macos")]
const BLACK: &[u8] = b"\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[?62;22c";
#[cfg(target_os = "macos")]
const LIGHT_TITLE: &str = "\x1b[1;38;5;90mTitle";
#[cfg(target_os = "macos")]
const DARK_TITLE: &str = "\x1b[1;38;5;13mTitle";

/// Prints [`DOCUMENT`] from a pipe, so that only the terminal can carry the question and answer.
#[cfg(target_os = "macos")]
fn show(args: &str) -> String {
    format!("printf '# Title\\n\\nSome `code`.\\n' | '{BIN}' {args}")
}

#[cfg(target_os = "macos")]
fn assert_shows(screen: &str, title: &str) {
    assert!(screen.contains(title), "{screen:?}");
    assert!(screen.contains("MODE-KEPT"), "terminal mode changed: {screen:?}");
    // The answer was neither echoed nor left for the shell.
    assert!(!screen.contains("rgb:"), "{screen:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn auto_takes_the_theme_from_the_terminal_answer() {
    for (answer, title) in [(WHITE, LIGHT_TITLE), (BLACK, DARK_TITLE)] {
        let screen = Terminal {
            answer,
            // The answer counts for more than this.
            env: &[("COLORFGBG", if title == LIGHT_TITLE { "15;0" } else { "0;15" })],
            ..Terminal::new(show(""))
        }
        .run_until(title);
        assert_eq!(screen.matches(QUESTION).count(), 1, "{screen:?}");
        assert_shows(&screen, title);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_terminal_without_osc_11_leaves_it_to_colorfgbg() {
    let screen = Terminal {
        // Only the device attributes come back.
        answer: b"\x1b[?1;2c",
        env: &[("COLORFGBG", "0;default;15")],
        ..Terminal::new(show(""))
    }
    .run_until(LIGHT_TITLE);
    assert_shows(&screen, LIGHT_TITLE);
}

#[cfg(target_os = "macos")]
#[test]
fn a_silent_terminal_gets_dark_without_a_long_wait() {
    let start = Instant::now();
    let screen = Terminal::new(show("")).run();
    assert!(screen.contains(QUESTION), "{screen:?}");
    assert_shows(&screen, DARK_TITLE);
    // The wait is 200 ms; the rest is starting the shell, on a machine that may be busy.
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
}

#[cfg(target_os = "macos")]
#[test]
fn the_terminal_is_not_asked_when_there_is_no_need() {
    for (args, term) in [
        ("--theme=dark", "xterm-256color"),
        ("--color=never", "xterm-256color"),
        ("", "dumb"),
        ("", "linux"),
    ] {
        let screen = Terminal {
            env: &[("TERM", term)],
            ..Terminal::new(show(args))
        }
        .run();
        assert!(!screen.contains(QUESTION), "{args} {term}: {screen:?}");
        assert!(screen.contains("MODE-KEPT"), "{screen:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_key_typed_right_after_the_answer_reaches_the_pager() {
    // The q arrives with the answer, and is the only one: a pager that missed it would not end.
    let screen = Terminal {
        answer: &[WHITE, b"q"].concat(),
        ..Terminal::new(show("--pager"))
    }
    .run_until(LIGHT_TITLE);
    assert!(screen.contains("\x1b[?1049l"), "{screen:?}");
    assert_shows(&screen, LIGHT_TITLE);
}

#[cfg(target_os = "macos")]
#[test]
fn what_was_typed_ahead_is_left_for_the_shell() {
    let screen = Terminal {
        early: b"typed ahead\r",
        ..Terminal::new(format!("sleep 1; {}; read -r line; echo \"GOT=$line\"", show("")))
    }
    .run();
    assert!(screen.contains("GOT=typed ahead"), "{screen:?}");
    // Reading through it for an answer would have lost it, so nothing is asked.
    assert!(!screen.contains(QUESTION), "{screen:?}");
    assert!(screen.contains(DARK_TITLE), "{screen:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn ctrl_c_during_the_question_ends_with_the_terminal_restored() {
    let screen = Terminal {
        answer: b"\x03",
        ..Terminal::new(format!("{}; echo STATUS=$?", show("")))
    }
    .run_until("STATUS=130");
    assert!(screen.contains("STATUS=130"), "{screen:?}");
    assert!(!screen.contains("Title"), "{screen:?}");
    assert!(screen.contains("MODE-KEPT"), "{screen:?}");
}
