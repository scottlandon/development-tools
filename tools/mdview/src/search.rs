//! What the pager looks for, and where it is in a line of text.

use std::ops::Range;

/// Text to look for. It matches regardless of case unless it has a capital in it.
pub(crate) struct Pattern {
    /// As typed.
    text: String,
    /// What is compared: folded to lower case unless the case counts.
    needle: String,
    exact: bool,
}

impl Pattern {
    pub(crate) fn new(text: &str) -> Self {
        let exact = text.chars().any(char::is_uppercase);
        let needle = if exact { text.to_string() } else { fold(text) };
        Pattern {
            text: text.to_string(),
            needle,
            exact,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The byte ranges of `line` that match, in order and not overlapping.
    pub(crate) fn find(&self, line: &str) -> Vec<Range<usize>> {
        if self.needle.is_empty() {
            return Vec::new();
        }
        if self.exact {
            return line
                .match_indices(&self.needle)
                .map(|(at, found)| at..at + found.len())
                .collect();
        }
        // A letter and its lower case may differ in length, so each byte of the folded line
        // remembers which character of the line it came from.
        let mut folded = String::with_capacity(line.len());
        let mut origin = Vec::with_capacity(line.len());
        for (at, c) in line.char_indices() {
            folded.extend(c.to_lowercase());
            origin.resize(folded.len(), at..at + c.len_utf8());
        }
        folded
            .match_indices(&self.needle)
            .filter_map(|(at, found)| {
                let first = origin.get(at)?;
                let last = origin.get(at + found.len() - 1)?;
                Some(first.start..last.end)
            })
            .collect()
    }
}

fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(pattern: &str, line: &'a str) -> Vec<&'a str> {
        Pattern::new(pattern)
            .find(line)
            .into_iter()
            .map(|range| &line[range])
            .collect()
    }

    #[test]
    fn case_counts_only_if_the_pattern_has_a_capital() {
        assert_eq!(found("the", "The other THE"), ["The", "the", "THE"]);
        assert_eq!(found("The", "The other THE the"), ["The"]);
        assert_eq!(found("éa", "ÉA éa"), ["ÉA", "éa"]);
        assert_eq!(found("Éa", "Éa éa"), ["Éa"]);
    }

    #[test]
    fn offsets_are_those_of_the_line_even_where_folding_changes_lengths() {
        // The lower case of `İ` is a byte longer than it is.
        assert_eq!(found("x", "İİx"), ["x"]);
        assert_eq!(found("i", "İx"), ["İ"]);
        assert_eq!(found("漢字", "a漢字b漢字"), ["漢字", "漢字"]);
    }

    #[test]
    fn matches_do_not_overlap_and_nothing_matches_nothing() {
        assert_eq!(found("aa", "aaaaa"), ["aa", "aa"]);
        assert_eq!(found("", "abc"), [""; 0]);
        assert_eq!(found("z", "abc"), [""; 0]);
    }
}
