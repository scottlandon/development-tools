//! Finding out whether the terminal's background is dark or light, for `--theme=auto`.
//!
//! The terminal is asked with OSC 11, followed by a request for its device attributes (DA1), which
//! every terminal answers. Answers come in the order of the questions, so once the second has arrived
//! the first is either in hand or never coming: nothing is left behind to be taken for typing, and a
//! terminal that doesn't know OSC 11 costs one round trip rather than the whole [`TIMEOUT`].
//!
//! There is no reading thread to be left holding the next key. The terminal is set to let a read give
//! up after a tenth of a second (`VMIN` 0, `VTIME` 1), and is put back as it was found.

use crate::theme::Theme;
use std::io::{ErrorKind, Read};
use std::time::{Duration, Instant};

/// A colour, each part from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rgb(pub(crate) [f64; 3]);

/// Ctrl-C was typed while the terminal was being asked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Interrupted;

/// How long to wait for a terminal that answers nothing. A read under way may add a tenth of a second.
const TIMEOUT: Duration = Duration::from_millis(200);

/// Far longer than both answers together.
const LONGEST_REPLY: usize = 256;

/// [`Theme::Dark`] or [`Theme::Light`]: by the background `query` reports, or else by `COLORFGBG`,
/// or else dark. `query` isn't called for a `term` that is known not to answer.
pub(crate) fn theme(
    term: &str,
    colorfgbg: Option<&str>,
    query: impl FnOnce() -> Result<Option<Rgb>, Interrupted>,
) -> Result<Theme, Interrupted> {
    let background = if matches!(term, "dumb" | "linux") {
        None
    } else {
        query()?
    };
    Ok(background
        .map(theme_for)
        .or_else(|| colorfgbg.and_then(from_colorfgbg))
        .unwrap_or_default())
}

/// The theme for a background of this colour.
fn theme_for(background: Rgb) -> Theme {
    // About where black text and white text stand out equally well, by WCAG's contrast ratio. Half
    // of full luminance would call light greys dark, as the eye is far from linear.
    if luminance(background) > 0.18 {
        Theme::Light
    } else {
        Theme::Dark
    }
}

/// Relative luminance as WCAG defines it, from 0 for black to 1 for white.
fn luminance(Rgb(rgb): Rgb) -> f64 {
    let [red, green, blue] = rgb.map(|c| {
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

/// `COLORFGBG` is `foreground;background`, sometimes with a field between, each one of the sixteen
/// terminal colours. Of those, white and the bright ones other than grey make a light background.
fn from_colorfgbg(value: &str) -> Option<Theme> {
    let (_, background) = value.rsplit_once(';')?;
    match background.parse::<u8>().ok()? {
        0..=6 | 8 => Some(Theme::Dark),
        7 | 9..=15 => Some(Theme::Light),
        _ => None,
    }
}

/// The colour in an answer to OSC 11, `ESC ] 11 ; rgb:R/G/B` ended by BEL or `ESC \`, wherever in
/// `reply` it is.
fn parse_reply(reply: &[u8]) -> Option<Rgb> {
    const START: &[u8] = b"\x1b]11;rgb:";
    let start = reply.windows(START.len()).position(|w| w == START)? + START.len();
    let rest = &reply[start..];
    let end = rest.iter().position(|&b| b == 0x07 || b == 0x1b)?;
    if rest[end] == 0x1b && rest.get(end + 1) != Some(&b'\\') {
        return None;
    }
    let mut parts = std::str::from_utf8(&rest[..end]).ok()?.split('/').map(component);
    let rgb = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(Rgb(rgb))
}

/// One to four hex digits, as a fraction of the largest number that many can write.
fn component(hex: &str) -> Option<f64> {
    if !(1..=4).contains(&hex.len()) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let largest = u16::MAX >> (16 - 4 * hex.len());
    let value = u16::from_str_radix(hex, 16).ok()?;
    Some(f64::from(value) / f64::from(largest))
}

/// Whether `reply` ends with an answer to DA1, `ESC [ ? 6 2 ; 2 2 c` and the like.
fn ends_with_device_attributes(reply: &[u8]) -> bool {
    let Some(reply) = reply.strip_suffix(b"c") else {
        return false;
    };
    reply
        .windows(3)
        .rposition(|w| w == b"\x1b[?")
        .is_some_and(|start| reply[start + 3..].iter().all(|&b| b.is_ascii_digit() || b == b';'))
}

/// Reads the answers from a terminal whose reads give up after a while, returning nothing then.
///
/// It takes a byte at a time and stops at the end of the second answer, so anything typed after that
/// stays where it is for the pager or the shell.
fn read_reply(mut tty: impl Read, timeout: Duration) -> Result<Vec<u8>, Interrupted> {
    let deadline = Instant::now() + timeout;
    let mut reply = Vec::new();
    let mut byte = [0];
    while !ends_with_device_attributes(&reply) && reply.len() < LONGEST_REPLY && Instant::now() < deadline {
        match tty.read(&mut byte) {
            Ok(0) => {}
            // Ctrl-C arrives as a byte, as the terminal's signals are off meanwhile.
            Ok(_) if byte[0] == 0x03 => return Err(Interrupted),
            Ok(_) => reply.push(byte[0]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    Ok(reply)
}

/// Asks the controlling terminal for its background colour. `None` if it can't or shouldn't be asked,
/// or doesn't say. Standard input and output aren't touched, as either may be a pipe.
#[cfg(unix)]
pub(crate) fn query() -> Result<Option<Rgb>, Interrupted> {
    use std::io::Write;

    let Ok(tty) = std::fs::File::options().read(true).write(true).open("/dev/tty") else {
        return Ok(None);
    };
    // A job in the background would be stopped for touching the terminal.
    if !rustix::termios::tcgetpgrp(&tty).is_ok_and(|group| group == rustix::process::getpgrp()) {
        return Ok(None);
    }
    let Ok(_restore) = unix::Quiet::new(&tty) else {
        return Ok(None);
    };
    // Keys typed ahead are meant for the pager or the shell, and reading through them to the answer
    // would lose them.
    if !rustix::io::ioctl_fionread(&tty).is_ok_and(|waiting| waiting == 0) {
        return Ok(None);
    }
    if (&tty).write_all(b"\x1b]11;?\x07\x1b[c").is_err() {
        return Ok(None);
    }
    Ok(parse_reply(&read_reply(&tty, TIMEOUT)?))
}

#[cfg(not(unix))]
pub(crate) fn query() -> Result<Option<Rgb>, Interrupted> {
    Ok(None)
}

#[cfg(unix)]
mod unix {
    use rustix::termios::{LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcsetattr};
    use std::fs::File;

    /// Holds the terminal in a mode for hearing its answers: input comes at once and unechoed, and a
    /// read gives up after a tenth of a second. Dropping it restores the mode it was found in.
    pub(super) struct Quiet<'a> {
        tty: &'a File,
        found: Termios,
    }

    impl<'a> Quiet<'a> {
        pub(super) fn new(tty: &'a File) -> rustix::io::Result<Self> {
            let found = tcgetattr(tty)?;
            let mut quiet = found.clone();
            // Without ISIG, Ctrl-C can't kill mdview and leave the terminal like this.
            quiet
                .local_modes
                .remove(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG);
            quiet.special_codes[SpecialCodeIndex::VMIN] = 0;
            quiet.special_codes[SpecialCodeIndex::VTIME] = 1;
            // `Now` rather than `Flush`, which would throw away what has been typed.
            tcsetattr(tty, OptionalActions::Now, &quiet)?;
            Ok(Quiet { tty, found })
        }
    }

    impl Drop for Quiet<'_> {
        fn drop(&mut self) {
            // Nothing could be done about a failure.
            _ = tcsetattr(self.tty, OptionalActions::Now, &self.found);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const DA1: &[u8] = b"\x1b[?62;22c";

    fn hex(colour: u32) -> Rgb {
        let [_, red, green, blue] = colour.to_be_bytes();
        Rgb([red, green, blue].map(|c| f64::from(c) / 255.0))
    }

    #[test]
    fn a_reply_is_read_at_any_width_and_with_either_ending() {
        for digits in ["f", "ff", "fff", "ffff"] {
            let zero = "0".repeat(digits.len());
            for end in ["\x07", "\x1b\\"] {
                let reply = format!("\x1b]11;rgb:{digits}/{zero}/{digits}{end}");
                assert_eq!(parse_reply(reply.as_bytes()), Some(Rgb([1.0, 0.0, 1.0])), "{reply:?}");
            }
        }
        // The parts need not be as wide as one another, and other things may come before and after.
        let reply = b"junk\x1b]11;rgb:8/80/FFFF\x07\x1b[?62c";
        assert_eq!(parse_reply(reply), Some(Rgb([8.0 / 15.0, 128.0 / 255.0, 1.0])));
    }

    #[test]
    fn anything_else_is_not_a_reply() {
        for reply in [
            &b""[..],
            b"q",
            DA1,
            // No terminator, or half of one.
            b"\x1b]11;rgb:ffff/ffff/ffff",
            b"\x1b]11;rgb:ffff/ffff/ffff\x1b",
            b"\x1b]11;rgb:ffff/ffff/ffff\x1b[?62c",
            // Another colour's answer.
            b"\x1b]10;rgb:ff/ff/ff\x07",
            b"\x1b]11;rgb:ff/ff\x07",
            b"\x1b]11;rgb:ff/ff/ff/ff\x07",
            b"\x1b]11;rgb:ff//ff\x07",
            b"\x1b]11;rgb:fffff/ff/ff\x07",
            b"\x1b]11;rgb:+f/ff/ff\x07",
            b"\x1b]11;rgb:gg/ff/ff\x07",
            b"\x1b]11;rgb:\xff/ff/ff\x07",
            b"\x1b]11;white\x07",
        ] {
            assert_eq!(parse_reply(reply), None, "{reply:?}");
        }
    }

    #[test]
    fn device_attributes_are_recognised_only_when_complete() {
        assert!(ends_with_device_attributes(DA1));
        assert!(ends_with_device_attributes(b"\x1b]11;rgb:c/c/c\x07\x1b[?1;2c"));
        for reply in [&b""[..], b"c", b"\x1b[?62;2", b"\x1b]11;rgb:cc/cc/cc", b"\x1b[?6x2c"] {
            assert!(!ends_with_device_attributes(reply), "{reply:?}");
        }
    }

    #[test]
    fn backgrounds_are_told_apart_by_luminance() {
        assert!(luminance(hex(0x00_0000)).abs() < 1e-9);
        assert!((luminance(hex(0xff_ffff)) - 1.0).abs() < 1e-9);
        // Black, and Solarized's base03, base02 and base01.
        for dark in [0x00_0000, 0x00_2b36, 0x07_3642, 0x58_6e75, 0x1e_1e1e, 0x70_7070] {
            assert_eq!(theme_for(hex(dark)), Theme::Dark, "{dark:06x}");
        }
        // White, Solarized's base3 and base2, and greys that black text reads best on.
        for light in [0xff_ffff, 0xfd_f6e3, 0xee_e8d5, 0xbb_bbbb, 0x80_8080] {
            assert_eq!(theme_for(hex(light)), Theme::Light, "{light:06x}");
        }
    }

    #[test]
    fn colorfgbg_names_the_background_last() {
        for (value, theme) in [
            ("15;0", Some(Theme::Dark)),
            ("7;6", Some(Theme::Dark)),
            ("15;8", Some(Theme::Dark)),
            ("0;7", Some(Theme::Light)),
            ("0;9", Some(Theme::Light)),
            ("0;15", Some(Theme::Light)),
            ("0;default;15", Some(Theme::Light)),
            ("15;default;0", Some(Theme::Dark)),
            ("0;16", None),
            ("0;default", None),
            ("15", None),
            ("", None),
            ("0;", None),
        ] {
            assert_eq!(from_colorfgbg(value), theme, "{value:?}");
        }
    }

    #[test]
    fn the_answer_counts_before_colorfgbg_which_counts_before_dark() {
        let found = |term, colorfgbg, answer| theme(term, colorfgbg, || Ok(answer)).unwrap();
        let (black, white) = (Some(hex(0)), Some(hex(0xff_ffff)));
        assert_eq!(found("xterm", Some("0;15"), black), Theme::Dark);
        assert_eq!(found("xterm", Some("15;0"), white), Theme::Light);
        assert_eq!(found("xterm", Some("0;15"), None), Theme::Light);
        assert_eq!(found("xterm", Some("junk"), None), Theme::Dark);
        assert_eq!(found("xterm", None, None), Theme::Dark);
        assert_eq!(theme("dumb", None, || panic!("asked")), Ok(Theme::Dark));
        assert_eq!(theme("linux", None, || panic!("asked")), Ok(Theme::Dark));
        assert_eq!(theme("xterm", None, || Err(Interrupted)), Err(Interrupted));
    }

    /// A terminal that has `.0` to say, and then stays silent.
    struct Typed(VecDeque<u8>);

    impl Read for Typed {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buffer)
        }
    }

    fn typed(bytes: &[u8]) -> Typed {
        Typed(bytes.iter().copied().collect())
    }

    #[test]
    fn reading_stops_at_the_last_answer_and_leaves_what_follows() {
        let answers = [b"\x1b]11;rgb:0/0/0\x07", DA1].concat();
        let mut tty = typed(&[answers.as_slice(), b"q"].concat());
        // Long enough that only the answer can have ended it.
        let reply = read_reply(&mut tty, Duration::from_secs(60)).unwrap();
        assert_eq!(reply, answers);
        assert_eq!(tty.0, b"q");
    }

    #[test]
    fn reading_gives_up_on_a_silent_terminal() {
        let start = Instant::now();
        let reply = read_reply(typed(b"\x1b]11;rg"), Duration::from_millis(20)).unwrap();
        assert_eq!(reply, b"\x1b]11;rg");
        assert!(start.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn reading_stops_at_ctrl_c_and_at_too_much() {
        assert_eq!(
            read_reply(typed(b"\x1b]\x03"), Duration::from_secs(60)),
            Err(Interrupted)
        );
        let reply = read_reply(std::io::repeat(b'x'), Duration::from_secs(60)).unwrap();
        assert_eq!(reply.len(), LONGEST_REPLY);
    }
}
