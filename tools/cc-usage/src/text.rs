//! Text that came from somewhere else, made fit to show.
//!
//! Model names and working directories are read out of transcripts, directory names off the
//! disk and arguments off the command line. Any of them can hold an escape sequence, which a
//! terminal obeys: it can retitle the window, move the cursor over what was printed, or on some
//! terminals worse. Nothing of the kind is printed as it came.

use std::borrow::Cow;
use std::fmt::Write as _;

/// `text` with each control character spelled out: `^[` for escape, `^?` for delete, `<9B>` for
/// the eight-bit ones. mdview spells them the same way. Tabs and line ends are spelled out too,
/// since nothing shown here runs to a second line or column.
pub fn shown(text: &str) -> Cow<'_, str> {
    if !text.contains(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match u32::from(c) {
            code @ 0..0x20 => {
                out.push('^');
                out.push(char::from_u32(code + 0x40).unwrap_or('?'));
            }
            0x7f => out.push_str("^?"),
            code @ 0x80..0xa0 => {
                let _ = write!(out, "<{code:02X}>");
            }
            _ => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// An argument or a path as it can be shown: what is not Unicode becomes U+FFFD.
pub fn shown_os(text: &std::ffi::OsStr) -> String {
    shown(&text.to_string_lossy()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_spelled_out() {
        assert_eq!(shown("a\x1b]0;PWN\x07b"), "a^[]0;PWN^Gb");
        assert_eq!(shown("\0\t\r\n\x1f"), "^@^I^M^J^_");
        assert_eq!(shown("a\x7fb"), "a^?b");
        assert_eq!(shown("a\u{80}\u{9b}31m\u{9f}b"), "a<80><9B>31m<9F>b");
        assert!(!shown("\x1b\u{9b}\x7f").contains(char::is_control));
    }

    #[test]
    fn everything_else_is_left_as_it_is() {
        for plain in ["", "claude-sonnet-5-5", "naïve café 日本語 🚀", "a b\u{a0}c"] {
            assert!(matches!(shown(plain), Cow::Borrowed(same) if same == plain), "{plain}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_is_not_unicode_is_shown_as_well_as_it_can_be() {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"a\xff\x1bb");
        assert_eq!(shown_os(name), "a\u{fffd}^[b");
    }
}
