//! Every colour mdview uses, in one place.

/// Which palette to use, named for the background it is meant to be read on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Theme {
    #[default]
    Dark,
    Light,
}

impl Theme {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            _ => None,
        }
    }

    pub(crate) fn palette(self) -> &'static Palette {
        match self {
            Theme::Dark => &DARK,
            Theme::Light => &LIGHT,
        }
    }
}

/// SGR parameters for the things that are coloured, and the syntax theme for code.
pub(crate) struct Palette {
    /// The whole style of each heading level, 1 to 6: weight and slant as well as colour. The first
    /// two also get a rule beneath.
    pub(crate) headings: [&'static str; 6],
    /// Inline code.
    pub(crate) code: &'static str,
    /// Borders, rules, quotation bars, addresses and other things that aren't the text itself.
    pub(crate) muted: &'static str,
    /// A theme in syntect's default set.
    pub(crate) syntax: &'static str,
}

/// The terminal's own bright colours, which read well on a dark background.
const DARK: Palette = Palette {
    headings: ["1;38;5;13", "1;38;5;14", "1;38;5;10", "1", "1;3", "2;3;38;5;7"],
    code: "38;5;14",
    muted: "38;5;8",
    syntax: "base16-ocean.dark",
};

/// Dark shades from the fixed part of the 256-colour table, as a terminal's own sixteen are often
/// too pale to read on white.
const LIGHT: Palette = Palette {
    // No dimming at level six: on white it leaves the grey too pale.
    headings: ["1;38;5;90", "1;38;5;25", "1;38;5;28", "1", "1;3", "3;38;5;240"],
    code: "38;5;125",
    muted: "38;5;243",
    syntax: "InspiredGitHub",
};
