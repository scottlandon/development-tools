//! Every colour mdview uses, in one place.

/// The names `--theme` and `MDVIEW_THEME` take, as an error message lists them.
pub(crate) const NAMES: &str = "auto, dark, light, solarized-dark or solarized-light";

/// Which palette to use, named for the background it is meant to be read on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Theme {
    #[default]
    Dark,
    Light,
    SolarizedDark,
    SolarizedLight,
}

impl Theme {
    pub(crate) fn palette(self) -> &'static Palette {
        match self {
            Theme::Dark => &DARK,
            Theme::Light => &LIGHT,
            Theme::SolarizedDark => &SOLARIZED_DARK,
            Theme::SolarizedLight => &SOLARIZED_LIGHT,
        }
    }
}

/// The theme asked for, which may be left to the terminal's background to decide.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThemeChoice {
    /// [`Theme::Dark`] or [`Theme::Light`], as [`crate::background`] finds.
    #[default]
    Auto,
    Fixed(Theme),
}

impl ThemeChoice {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let theme = match name {
            "auto" => return Some(ThemeChoice::Auto),
            "dark" => Theme::Dark,
            "light" => Theme::Light,
            "solarized-dark" => Theme::SolarizedDark,
            "solarized-light" => Theme::SolarizedLight,
            _ => return None,
        };
        Some(ThemeChoice::Fixed(theme))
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

// Solarized (https://ethanschoonover.com/solarized/) is defined by exact colours, so these are
// 24-bit rather than the nearest in the 256-colour table. Magenta d33682, blue 268bd2 and green
// 859900 head the sections, and code is cyan 2aa198.

/// Muted is base01 586e75, and the sixth heading a dimmed base1 93a1a1.
const SOLARIZED_DARK: Palette = Palette {
    headings: [
        "1;38;2;211;54;130",
        "1;38;2;38;139;210",
        "1;38;2;133;153;0",
        "1",
        "1;3",
        "2;3;38;2;147;161;161",
    ],
    code: "38;2;42;161;152",
    muted: "38;2;88;110;117",
    syntax: "Solarized (dark)",
};

/// The base tones change places: muted is base1 93a1a1, and the sixth heading base01 586e75, not
/// dimmed for the same reason as in [`LIGHT`].
const SOLARIZED_LIGHT: Palette = Palette {
    headings: [
        "1;38;2;211;54;130",
        "1;38;2;38;139;210",
        "1;38;2;133;153;0",
        "1",
        "1;3",
        "3;38;2;88;110;117",
    ],
    code: "38;2;42;161;152",
    muted: "38;2;147;161;161",
    syntax: "Solarized (light)",
};
