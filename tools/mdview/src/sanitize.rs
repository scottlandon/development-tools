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
///
/// The characters that show nothing but change how the text around them reads are spelled out as
/// well, as `<U+202E>`: see [`is_invisible`].
fn clean(text: &str, lines: bool) -> Cow<'_, str> {
    let control = |c: char| c.is_control() && !(lines && matches!(c, '\n' | '\t'));
    if !text.contains(|c| control(c) || is_invisible(c)) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut spelled = false;
    let mut before = None;
    // Whether this is the run of tag characters that says which flag a 🏴 is.
    let mut flag = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let after = chars.peek().copied();
        let shown = match c {
            _ if control(c) => false,
            JOINER | NON_JOINER => before.is_some_and(joins) && after.is_some_and(joins),
            TAGS_START..=TAGS_END => flag,
            _ => !is_invisible(c),
        };
        flag = c == BLACK_FLAG || (flag && matches!(c, TAGS_START..TAGS_END));
        before = Some(c);
        if shown {
            out.push(c);
            continue;
        }
        spelled = true;
        match c {
            '\0'..='\x1f' => out.extend(['^', char::from(c as u8 + b'@')]),
            '\x7f' => out.push_str("^?"),
            // Writing to a string cannot fail.
            '\u{80}'..='\u{9f}' => _ = write!(out, "<{:02X}>", u32::from(c)),
            _ => _ = write!(out, "<U+{:04X}>", u32::from(c)),
        }
    }
    // Joiners and flags where they belong: nothing was changed after all.
    if spelled { Cow::Owned(out) } else { Cow::Borrowed(text) }
}

/// ZERO WIDTH JOINER: what holds 👩‍🚀 together, and shapes letters in Arabic and Indic scripts.
const JOINER: char = '\u{200D}';
/// ZERO WIDTH NON-JOINER: ordinary spelling in Persian, among others.
const NON_JOINER: char = '\u{200C}';
/// WAVING BLACK FLAG, which the tag characters after it turn into the flag of, say, Scotland.
const BLACK_FLAG: char = '\u{1F3F4}';
const TAGS_START: char = '\u{E0000}';
/// CANCEL TAG, which ends a flag.
const TAGS_END: char = '\u{E007F}';

/// Whether `c` takes no room on screen and yet changes what the reader sees or the terminal does
/// with the text around it, which is how a document can show one thing and say another:
///
/// - the marks, embeddings, overrides and isolates of bidirectional text, which can reorder what
///   follows them (U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069);
/// - the zero-width space, joiners, word joiner and byte-order mark, which can split a word or an
///   address unseen (U+200B to U+200D, U+2060, U+FEFF);
/// - the tag characters, a whole hidden alphabet (U+E0000 to U+E007F).
///
/// The two joiners and the tags have honest uses, which [`clean`] lets through.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | TAGS_START..=TAGS_END
    )
}

/// Whether a joiner next to `c` can be doing its proper work: between the letters of the scripts
/// that need it, or the parts of an emoji. Those are all past the Latin letters, where, as in
/// `pay\u{200d}pal.com`, a joiner does nothing but hide.
fn joins(c: char) -> bool {
    c >= '\u{0300}' && !c.is_whitespace() && !c.is_control() && !is_invisible(c)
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

    #[test]
    fn characters_that_reorder_or_hide_text_are_spelled_out() {
        // "Trojan source": the override makes the rest read backwards.
        assert_eq!(clean("user\u{202E}nimda", true), "user<U+202E>nimda");
        let bidi = "\u{061C}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}";
        assert_eq!(
            clean(bidi, true),
            "<U+061C><U+200E><U+200F><U+202A><U+202B><U+202C><U+202D><U+202E><U+2066><U+2067><U+2068><U+2069>"
        );
        assert_eq!(
            clean("a\u{200B}b\u{2060}c\u{FEFF}d\u{E0041}e", false),
            "a<U+200B>b<U+2060>c<U+FEFF>d<U+E0041>e"
        );
        // Nothing near them is touched.
        assert_eq!(
            clean("עברית\u{200F} and\tالعربية\n", true),
            "עברית<U+200F> and\tالعربية\n"
        );
    }

    #[test]
    fn joiners_are_left_where_they_shape_letters_or_emoji() {
        for honest in [
            "👩\u{200D}🚀",
            "👨\u{200D}👩\u{200D}👧",
            "🏳\u{FE0F}\u{200D}🌈",
            "👍🏽 🧑🏿\u{200D}🦰",
            // Persian and Malayalam.
            "می\u{200C}خواهم",
            "ക\u{0D4D}\u{200D}ഷ",
        ] {
            assert!(matches!(clean(honest, true), Cow::Borrowed(_)), "{honest:?}");
        }
        // Not among Latin letters, at either end, doubled or beside a space.
        assert_eq!(clean("pay\u{200D}pal.com", true), "pay<U+200D>pal.com");
        assert_eq!(clean("goo\u{200C}gle", true), "goo<U+200C>gle");
        assert_eq!(clean("\u{200D}👩", true), "<U+200D>👩");
        assert_eq!(clean("👩\u{200D}", true), "👩<U+200D>");
        assert_eq!(clean("👩\u{200D}\u{200D}🚀", true), "👩<U+200D><U+200D>🚀");
        assert_eq!(clean("می\u{200C} خواهم", true), "می<U+200C> خواهم");
    }

    #[test]
    fn tag_characters_are_left_only_where_they_name_a_flag() {
        let scotland = "🏴\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}";
        assert!(matches!(clean(scotland, true), Cow::Borrowed(_)));
        assert_eq!(
            clean(&format!("{scotland}\u{E0041}"), true),
            format!("{scotland}<U+E0041>")
        );
        assert_eq!(
            clean("a\u{E0068}\u{E0069}\u{E007F}", true),
            "a<U+E0068><U+E0069><U+E007F>"
        );
    }

    #[test]
    fn what_is_spelled_out_takes_the_room_it_is_seen_to() {
        use unicode_width::UnicodeWidthStr;
        assert_eq!(clean("a\u{202E}b", true).width(), "a<U+202E>b".len());
    }
}
