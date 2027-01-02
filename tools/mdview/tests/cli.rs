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
    for expected in ["Welcome to mdview\n═", "• First item", "☑ Parse markdown", "println!"] {
        assert!(text.contains(expected), "missing {expected:?} in {text:?}");
    }
    assert!(!text.contains("\x1b[?1049h"), "entered the alternate screen");
    assert!(!text.contains("h for help"), "drew the pager's status bar");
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
fn a_bad_flag_or_value_is_a_usage_error_rather_than_a_wait_on_stdin() {
    for (args, message) in [
        (&["--color=sometimes"][..], "not `sometimes`"),
        (&["--color"], "--color needs a value"),
        (&["--colour=never"], "unexpected argument `--colour=never`"),
        (&["--links=maybe"], "not `maybe`"),
    ] {
        let out = run(args, SAMPLE);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&out), "");
        let error = stderr(&out);
        assert!(error.contains(message) && error.contains("Usage:"), "{args:?}: {error}");
    }
}

/// What is wrong is said on the terminal, in the words of whoever named the file or set the variable.
#[test]
fn a_usage_error_cannot_send_anything_to_the_terminal() {
    let title = "\x1b]0;PWN\x07";
    let from_theme = run_with(&[], &[("MDVIEW_THEME", title)], SAMPLE);
    let outputs = [
        run(&[&format!("-x{title}.md")], SAMPLE),
        run(&[&format!("--color={title}")], SAMPLE),
        run(&["--links", title], SAMPLE),
        run(&[&format!("--theme={title}")], SAMPLE),
        from_theme,
    ];
    for out in outputs {
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error = stderr(&out);
        assert!(error.contains("^[]0;PWN^G") && error.contains("Usage:"), "{error:?}");
        assert!(!error.contains(['\x1b', '\x07']), "{error:?}");
    }
}

#[test]
fn asking_for_no_pager_or_the_pager_changes_nothing_in_a_pipe() {
    let piped = printed(&[], &[]);
    for args in [["--no-pager"], ["-P"], ["--pager"]] {
        assert_eq!(printed(&args, &[]), piped, "{args:?}");
    }
}

#[test]
fn following_standard_input_or_into_a_pipe_is_a_usage_error() {
    for (args, reason) in [
        (&["--follow"][..], "standard input"),
        (&["--follow", "-"], "standard input"),
        (&["--follow", FIXTURE], "terminal"),
    ] {
        let out = run(args, SAMPLE);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(stdout(&out), "");
        assert!(stderr(&out).contains(reason), "{args:?}: {out:?}");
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

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sample.md");
const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/README.md");

/// Lines short enough to be highlighted can still be slow: without a limit these take minutes in
/// a release build, which gives them a second.
#[test]
#[ignore = "an unoptimised build takes a minute over it: cargo test --release -p mdview -- --ignored"]
fn code_made_to_be_slow_to_highlight_is_not_waited_for() {
    let line = "a.".repeat(1000);
    let markdown = format!("```java\n{}```\n", format!("{line}\n").repeat(2000));
    let started = std::time::Instant::now();
    let out = run(&["--color=always"], &markdown);
    let took = started.elapsed();
    assert!(out.status.success(), "{out:?}");
    let allowed = if cfg!(debug_assertions) { 180 } else { 10 };
    assert!(took < std::time::Duration::from_secs(allowed), "took {took:?}");
    // Every line is still shown, the later ones in a single colour.
    let text = stdout(&out);
    assert_eq!(text.lines().count(), 2002, "{text:?}");
    let plain = text.matches(&line).count();
    assert!((1..2000).contains(&plain), "{plain} lines left plain: {text:?}");
}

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
    let start = format!(
        "==> {FIXTURE} <==\n{sample}\n==> standard input <==\nfrom the pipe\n\n==> {README} <==\nmdview\n══════\n"
    );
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
        assert!(stdout(&among).contains("Welcome to mdview"), "{among:?}");
        assert!(stderr(&among).contains(reason), "{among:?}");
    }
}

/// A pipe nobody writes to and a link to `/dev/zero`, as `mdview *` might come across them.
#[test]
fn what_is_not_a_regular_file_is_reported_and_the_rest_shown() {
    let dir = std::env::temp_dir().join(format!("mdview-cli-special-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let (pipe, zero, good) = (path("pipe.md"), path("zero.md"), path("good.md"));
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
    std::fs::write(&good, "# Good\n").unwrap();

    // Standard input is closed at once by `run`, so only the named pipe could be waited on.
    let (done, result) = std::sync::mpsc::channel();
    let args = [pipe.clone(), zero.clone(), good];
    std::thread::spawn(move || done.send(run(&[&args[0], &args[1], &args[2]], "")));
    let out = result.recv_timeout(std::time::Duration::from_secs(20));
    let _ = std::fs::remove_dir_all(&dir);
    let out = out.expect("mdview came back");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let error = stderr(&out);
    assert!(
        error.contains(&format!("mdview: {pipe}: not a regular file")),
        "{error}"
    );
    assert!(
        error.contains(&format!("mdview: {zero}: not a regular file")),
        "{error}"
    );
    assert!(stdout(&out).contains("Good\n═"), "{out:?}");
}

/// `mdview <(command)` names a pipe too, but one that was asked for.
#[test]
fn a_pipe_the_shell_made_is_still_read() {
    for name in ["/dev/stdin", "/dev/fd/0"] {
        let out = run(&[name], "# Piped\n");
        assert!(out.status.success(), "{name}: {out:?}");
        assert!(stdout(&out).contains("Piped\n═"), "{name}: {out:?}");
    }
}

#[test]
fn standard_input_without_an_end_is_given_up_on() {
    // A byte more than is read of any one input.
    let endless = "a".repeat(64 * 1024 * 1024 + 1);
    let out = run(&[], &endless);
    assert_eq!(out.status.code(), Some(1), "{:?}", out.status);
    assert_eq!(stdout(&out), "");
    assert_eq!(
        stderr(&out),
        "mdview: standard input: is longer than 64 MiB, the most mdview reads\n"
    );
}

/// Runs BIN with `args` where there is no terminal to be found: in a session of its own, so
/// without `/dev/tty`, and with nothing but pipes to read and write. Returns what it did, and what
/// it ran `tput` with, `tput` being a stand-in that is first on its `PATH`.
///
/// Leaving the session takes `setsid`, which Rust's `Command` reaches only through `unsafe`, so
/// perl does it: it is on macOS, and on anything that has git.
fn run_without_a_terminal(name: &str, args: &[&str]) -> (Output, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("mdview-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (tput, log) = (dir.join("tput"), dir.join("ran"));
    std::fs::write(&tput, "#!/bin/sh\necho \"$*\" >> \"$TPUT_LOG\"\necho 80\n").unwrap();
    std::fs::set_permissions(&tput, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", dir.display());
    // What this test rests on: the stand-in is the `tput` that would be run.
    let found = Command::new("/bin/sh")
        .args(["-c", "tput cols"])
        .env("PATH", &path)
        .env("TPUT_LOG", &log)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&found.stdout), "80\n", "{found:?}");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "cols\n");
    std::fs::remove_file(&log).unwrap();

    let out = Command::new("/usr/bin/perl")
        .args([
            "-MPOSIX",
            "-e",
            "setsid() != -1 or die qq(setsid: $!); exec @ARGV or die qq(exec: $!)",
        ])
        .arg(BIN)
        .args(args)
        .env_clear()
        .env("PATH", &path)
        .env("TPUT_LOG", &log)
        .env("HOME", &dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let ran = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::remove_dir_all(&dir).unwrap();
    (out, ran)
}

/// The terminal library, asked for a size where there is no terminal, runs `tput` from `PATH`.
#[test]
fn no_other_program_is_run_to_find_the_width() {
    for args in [&[FIXTURE][..], &["-P", FIXTURE], &["--pager", FIXTURE]] {
        let (out, ran) = run_without_a_terminal("tput", args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert_eq!(ran, "", "{args:?} ran tput");
        // Eighty columns, when nothing says otherwise.
        let text = stdout(&out);
        assert!(text.contains("Welcome to mdview"), "{args:?}: {text}");
        let widest = text.lines().map(|line| line.chars().count()).max();
        assert!(
            widest.is_some_and(|width| (60..=80).contains(&width)),
            "{args:?}: {widest:?}"
        );
    }
}

/// What a terminal of `rows` by `cols` shows when `sh` runs `command` in it and `keys` are typed,
/// each given time to arrive on its own. `command` must leave the shell to report on the terminal
/// afterwards. The flag says whether it all ended of its own accord and successfully.
#[cfg(target_os = "macos")]
fn in_a_terminal(rows: u16, cols: u16, command: &str, keys: &[&[u8]]) -> (bool, String) {
    use std::time::Duration;

    let mut child = Command::new("script")
        .args(["-q", "/dev/null", "sh", "-c"])
        .arg(format!(
            "stty rows {rows} cols {cols}; {command}; status=$?; stty -a; exit $status"
        ))
        .env_clear()
        .env("TERM", "xterm-256color")
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for key in keys {
        std::thread::sleep(Duration::from_millis(600));
        // A pager that already gave up closes the pipe; the screen says why.
        let _ = input.write_all(key).and_then(|()| input.flush());
    }
    std::thread::sleep(Duration::from_millis(600));
    // A pager that never saw the q would otherwise hang the test run.
    let exited = child.try_wait().unwrap().is_some();
    if !exited {
        child.kill().unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    (exited && out.status.success(), stdout(&out))
}

/// Tries a terminal session until what it showed passes `check`, which returns what was wrong. A
/// loaded machine can be slow to start the pager, so one failure is not enough.
#[cfg(target_os = "macos")]
fn session(rows: u16, command: &str, keys: &[&[u8]], check: impl Fn(&str) -> Result<(), String>) {
    let mut last = String::new();
    for _ in 0..3 {
        let (ok, screen) = in_a_terminal(rows, 60, command, keys);
        let restored = screen.contains("icanon") && !screen.contains("-icanon");
        let left = screen.matches("\x1b[?1049h").count() == screen.matches("\x1b[?1049l").count();
        match check(&screen) {
            Ok(()) if ok && restored && left => return,
            result => last = format!("ok={ok} restored={restored} left={left} {result:?}\n{screen:?}"),
        }
    }
    panic!("terminal session didn't look right:\n{last}");
}

#[cfg(target_os = "macos")]
fn expect(holds: bool, what: &str) -> Result<(), String> {
    if holds { Ok(()) } else { Err(what.to_string()) }
}

/// The markdown arrives on stdin, so the pager has to take its keys from the terminal instead.
/// crossterm's default event reader cannot do that on macOS, which this would catch.
#[cfg(target_os = "macos")]
#[test]
fn the_pager_reads_keys_from_the_terminal_when_stdin_is_a_pipe() {
    // End, then q.
    session(
        12,
        &format!("seq -f '- item%g' 1 60 | '{BIN}'"),
        &[b"\x1b[F", b"q"],
        |screen| {
            expect(screen.contains("\x1b[?1049h"), "the pager never opened")?;
            expect(screen.contains("item60") && screen.contains("100%"), "did not scroll")
        },
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_short_document_is_printed_without_the_pager() {
    let short = format!("seq -f '- item%g' 1 5 | '{BIN}'");
    session(12, &short, &[], |screen| {
        expect(!screen.contains("\x1b[?1049h"), "entered the alternate screen")?;
        expect(screen.contains("item5"), "not printed")
    });
    // Unless the pager is asked for.
    session(12, &format!("{short} --pager"), &[b"q"], |screen| {
        expect(screen.contains("\x1b[?1049h"), "the pager never opened")
    });
    // Nor does a long one open it when told not to.
    session(12, &format!("seq -f '- item%g' 1 60 | '{BIN}' -P"), &[], |screen| {
        expect(!screen.contains("\x1b[?1049h"), "entered the alternate screen")?;
        expect(screen.contains("item60"), "not printed")
    });
}

#[cfg(target_os = "macos")]
#[test]
fn a_search_typed_at_the_terminal_jumps_and_highlights() {
    session(
        12,
        &format!("seq -f '- item%g' 1 60 | '{BIN}'"),
        &[b"/item42", b"\r", b"q"],
        |screen| {
            expect(screen.contains("\x1b[7mitem42\x1b[27m"), "no match highlighted")?;
            expect(screen.contains("line 1 of 1"), "nothing said about the match")
        },
    );
}

/// Following waits for keys with a time limit, which the terminal's event source must honour.
#[cfg(target_os = "macos")]
#[test]
fn a_followed_file_is_shown_again_without_a_key_being_pressed() {
    let file = std::env::temp_dir().join(format!("mdview-follow-{}.md", std::process::id()));
    let path = file.display();
    // Written to once the pager has been up for a while; a short one must still page.
    let command =
        format!("echo before > '{path}'; (sleep 1; echo; echo afterwards) >> '{path}' & '{BIN}' --follow '{path}'");
    session(12, &command, &[b"", b"", b"", b"q"], |screen| {
        expect(screen.contains("\x1b[?1049h"), "the pager never opened")?;
        expect(screen.contains("following"), "not said to be following")?;
        expect(screen.contains("afterwards"), "the change was not shown")
    });
    std::fs::remove_file(&file).unwrap();
}

/// Every signal that ends the pager has it put the terminal back first, and say which it was.
#[cfg(target_os = "macos")]
#[test]
fn a_signal_puts_the_terminal_back_before_the_pager_exits() {
    for (signal, status) in [("HUP", 129), ("INT", 130), ("QUIT", 131), ("TERM", 143)] {
        // Sent from beside the pager once it is up; `-P $$` keeps it to this shell's own child.
        let command =
            format!("(sleep 1.5; pkill -{signal} -P $$ -x mdview) & '{BIN}' --mouse '{README}'; echo \"status=$?\"");
        session(12, &command, &[b"", b"", b"", b""], |screen| {
            expect(screen.contains("\x1b[?1049h"), "the pager never opened")?;
            expect(screen.contains("\x1b[?1000l"), "the mouse was not released")?;
            // Leaving the alternate screen and showing the cursor are the last things it does.
            expect(
                screen.contains(&format!("\x1b[?1049l\x1b[?25hstatus={status}")),
                "not restored, or not that status",
            )
        });
    }
}

/// With an interactive shell, as it takes one to notice that a job has stopped.
#[cfg(target_os = "macos")]
#[test]
fn ctrl_z_gives_the_terminal_to_the_shell_until_fg() {
    let page = format!("'{BIN}' '{README}'\r");
    session(
        12,
        "HISTFILE=/dev/null bash --norc --noprofile -i",
        &[
            page.as_bytes(),
            b"",
            b"\x1a",
            b"stty -a\r",
            b"fg\r",
            b"",
            b"q",
            b"exit\r",
        ],
        |screen| {
            let (_, stopped) = screen.split_once("\x1b[?1049l").ok_or("never left the pager")?;
            let (shell, resumed) = stopped.split_once("\x1b[?1049h").ok_or("never came back")?;
            expect(shell.starts_with("\x1b[?25h"), "the cursor stayed hidden")?;
            expect(
                shell.contains("icanon") && !shell.contains("-icanon"),
                "the shell got a raw terminal",
            )?;
            expect(resumed.contains("\x1b[7m mdview "), "not drawn again")
        },
    );
}

/// A stop that mdview has no say in: the shell may change the terminal before continuing it.
#[cfg(target_os = "macos")]
#[test]
fn a_pager_stopped_and_continued_from_outside_takes_the_terminal_again() {
    let command = format!(
        "(sleep 1.5; pkill -STOP -P $$ -x mdview; sleep 0.5; pkill -CONT -P $$ -x mdview) & '{BIN}' '{README}'"
    );
    session(12, &command, &[b"", b"", b"", b"", b"q"], |screen| {
        expect(screen.matches("\x1b[?1049h").count() == 2, "not entered again")
    });
}
