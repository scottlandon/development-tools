//! Keeps the document from talking to the terminal.
//!
//! Every string the parser hands over goes through [`event`] before the renderer sees it, so the only
//! control characters and escape sequences in the output are the ones mdview writes itself. It has to
//! happen after parsing: `&#27;` in the source is an ordinary entity until the parser has decoded it.

use pulldown_cmark::{CodeBlockKind, CowStr, Event, Tag};
use std::borrow::Cow;
use std::fmt::Write;

/// `text` with every control character (C0, DEL and C1) spelled out: caret notation for the first
/// two (`^[` for ESC), `<9B>` for C1. With `lines`, newlines and tabs stay, as they are layout;
/// without it, for things like addresses, they are spelled out too.
fn clean(text: &str, lines: bool) -> Cow<'_, str> {
    let unsafe_char = |c: char| c.is_control() && !(lines && matches!(c, '\n' | '\t'));
    if !text.contains(unsafe_char) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            _ if !unsafe_char(c) => out.push(c),
            '\0'..='\x1f' => out.extend(['^', char::from(c as u8 + b'@')]),
            '\x7f' => out.push_str("^?"),
            // Writing to a string cannot fail.
            _ => _ = write!(out, "<{:02X}>", u32::from(c)),
        }
    }
    Cow::Owned(out)
}

/// A file's name, made safe to print: anything may be in one.
pub(crate) fn name(name: &std::ffi::OsStr) -> String {
    clean(&name.to_string_lossy(), false).into_owned()
}

/// Something typed, or from the command line or the environment, made safe to print in a message.
pub(crate) fn line(text: &str) -> Cow<'_, str> {
    clean(text, false)
}

fn cow(text: CowStr<'_>, lines: bool) -> CowStr<'_> {
    match clean(&text, lines) {
        Cow::Borrowed(_) => text,
        Cow::Owned(cleaned) => cleaned.into(),
    }
}

/// A document's text: may run over several lines.
fn body(text: CowStr<'_>) -> CowStr<'_> {
    cow(text, true)
}

/// An address, title, label or language tag: has no business containing any control character.
fn field(text: CowStr<'_>) -> CowStr<'_> {
    cow(text, false)
}

/// The event with all of its strings made safe to print.
pub(crate) fn event(event: Event<'_>) -> Event<'_> {
    match event {
        Event::Text(text) => Event::Text(body(text)),
        Event::Code(text) => Event::Code(body(text)),
        Event::Html(text) => Event::Html(body(text)),
        Event::InlineHtml(text) => Event::InlineHtml(body(text)),
        Event::InlineMath(text) => Event::InlineMath(body(text)),
        Event::DisplayMath(text) => Event::DisplayMath(body(text)),
        Event::FootnoteReference(label) => Event::FootnoteReference(field(label)),
        Event::Start(tag) => Event::Start(start(tag)),
        other => other,
    }
}

/// Heading ids and classes are left alone: they are only filled in with an option mdview doesn't set.
fn start(tag: Tag<'_>) -> Tag<'_> {
    match tag {
        Tag::CodeBlock(CodeBlockKind::Fenced(lang)) => Tag::CodeBlock(CodeBlockKind::Fenced(field(lang))),
        Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        } => Tag::Link {
            link_type,
            dest_url: field(dest_url),
            title: field(title),
            id: field(id),
        },
        Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        } => Tag::Image {
            link_type,
            dest_url: field(dest_url),
            title: field(title),
            id: field(id),
        },
        Tag::FootnoteDefinition(label) => Tag::FootnoteDefinition(field(label)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_spelled_out() {
        assert_eq!(clean("a\x1b]0;evil\x07b", true), "a^[]0;evil^Gb");
        assert_eq!(clean("\x00\x08\r\x7f\u{80}\u{9b}\u{9f}", true), "^@^H^M^?<80><9B><9F>");
        assert_eq!(clean("tab\there\nnext", true), "tab\there\nnext");
        assert_eq!(clean("tab\there\nnext", false), "tab^Ihere^Jnext");
        assert!(matches!(clean("héllo 漢字 🎉", false), Cow::Borrowed(_)));
    }
}
