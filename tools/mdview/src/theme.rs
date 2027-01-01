//! Every colour mdview uses, in one place.

/// SGR parameters for the things that are coloured, and the syntax theme for code.
pub(crate) struct Palette {
    /// Heading levels 1 to 6.
    pub(crate) headings: [&'static str; 6],
    /// Inline code.
    pub(crate) code: &'static str,
    /// Borders, rules, quotation bars, addresses and other things that aren't the text itself.
    pub(crate) muted: &'static str,
    /// A theme in syntect's default set.
    pub(crate) syntax: &'static str,
}

pub(crate) const DARK: Palette = Palette {
    headings: ["38;5;13", "38;5;14", "38;5;10", "38;5;11", "38;5;12", "38;5;7"],
    code: "38;5;14",
    muted: "38;5;8",
    syntax: "base16-ocean.dark",
};
