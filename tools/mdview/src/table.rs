//! Tables: collected whole, so that the columns can be lined up, then drawn with box characters.

use crate::wrap::{clip, visible_width};
use pulldown_cmark::Alignment;

/// The escape sequences that switch a style on and off; empty when output is plain.
pub(crate) type Toggle = (String, String);

#[derive(Default)]
pub(crate) struct Table {
    aligns: Vec<Alignment>,
    /// Finished rows, the header first. Cells hold styled text on one line.
    rows: Vec<Vec<String>>,
    row: Vec<String>,
}

impl Table {
    pub(crate) fn new(aligns: Vec<Alignment>) -> Self {
        Table {
            aligns,
            ..Table::default()
        }
    }

    pub(crate) fn in_head(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn push_cell(&mut self, cell: String) {
        self.row.push(cell);
    }

    pub(crate) fn end_row(&mut self) {
        self.rows.push(std::mem::take(&mut self.row));
    }

    /// The table's lines, none wider than `width`. If it doesn't fit as it is, the widest columns are
    /// narrowed and the cells that no longer fit them are cut short with `…`.
    pub(crate) fn lay_out(&self, width: usize, border: &Toggle, head: &Toggle) -> Vec<String> {
        let columns = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return Vec::new();
        }
        let mut natural = vec![1; columns];
        for row in &self.rows {
            for (widest, cell) in natural.iter_mut().zip(row) {
                *widest = (*widest).max(visible_width(cell));
            }
        }
        // Cells have a space each side, unless there are too many columns to afford that.
        let pad = usize::from(4 * columns < width);
        let frame = (2 * pad + 1) * columns + 1;
        let widths = fit(&natural, width.saturating_sub(frame).max(columns));

        let (on, off) = border;
        let bar = format!("{on}│{off}");
        let rule = |left, middle, right| {
            let cells: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2 * pad)).collect();
            format!("{on}{left}{}{right}{off}", cells.join(middle))
        };
        let line = |row: &[String], style: Option<&Toggle>| {
            let mut line = bar.clone();
            for (i, &column) in widths.iter().enumerate() {
                let cell = clip(row.get(i).map_or("", String::as_str), column);
                let slack = column.saturating_sub(visible_width(&cell));
                let before = match self.aligns.get(i) {
                    Some(Alignment::Right) => slack,
                    Some(Alignment::Center) => slack / 2,
                    _ => 0,
                };
                let (start, end) = style.map_or(("", ""), |(on, off)| (on.as_str(), off.as_str()));
                line.push_str(&" ".repeat(pad + before));
                line.extend([start, &cell, end]);
                line.push_str(&" ".repeat(slack - before + pad));
                line.push_str(&bar);
            }
            line
        };

        let mut lines = vec![rule('┌', "┬", '┐')];
        for (i, row) in self.rows.iter().enumerate() {
            lines.push(line(row, (i == 0).then_some(head)));
            if i == 0 && self.rows.len() > 1 {
                lines.push(rule('├', "┼", '┤'));
            }
        }
        lines.push(rule('└', "┴", '┘'));
        // Only a table with more columns than the screen has room for is still too wide.
        for line in &mut lines {
            *line = clip(line, width).into_owned();
        }
        lines
    }
}

/// Column widths adding up to no more than `budget`, which is at least one per column: narrow
/// columns keep their width, and the wide ones share what is left evenly.
fn fit(natural: &[usize], budget: usize) -> Vec<usize> {
    if natural.iter().sum::<usize>() <= budget {
        return natural.to_vec();
    }
    let total = |limit: usize| natural.iter().map(|&w| w.min(limit)).sum::<usize>();
    let limit = (1..=budget).rev().find(|&l| total(l) <= budget).unwrap_or(1);
    let mut spare = budget.saturating_sub(total(limit));
    natural
        .iter()
        .map(|&w| {
            if w > limit && spare > 0 {
                spare -= 1;
                limit + 1
            } else {
                w.min(limit)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table of plain cells, the first row its header.
    fn table(aligns: &[Alignment], rows: &[&[&str]]) -> Table {
        let mut table = Table::new(aligns.to_vec());
        for row in rows {
            for cell in *row {
                table.push_cell((*cell).to_string());
            }
            table.end_row();
        }
        table
    }

    fn plain(table: &Table, width: usize) -> Vec<String> {
        table.lay_out(width, &Toggle::default(), &Toggle::default())
    }

    #[test]
    fn columns_are_aligned_as_asked() {
        use Alignment::{Center, Left, Right};
        let t = table(
            &[Left, Center, Right],
            &[&["left", "centre", "right"], &["a", "b", "c"], &["漢字", "", "1234567"]],
        );
        assert_eq!(
            plain(&t, 80),
            [
                "┌──────┬────────┬─────────┐",
                "│ left │ centre │   right │",
                "├──────┼────────┼─────────┤",
                "│ a    │   b    │       c │",
                "│ 漢字 │        │ 1234567 │",
                "└──────┴────────┴─────────┘",
            ]
        );
    }

    #[test]
    fn the_widest_columns_give_way_and_cells_are_cut() {
        assert_eq!(fit(&[3, 20, 40], 30), [3, 14, 13]);
        assert_eq!(fit(&[3, 4], 30), [3, 4]);
        assert_eq!(fit(&[9, 9], 2), [1, 1]);

        let t = table(
            &[],
            &[&["name", "description"], &["mdview", "renders markdown in a terminal"]],
        );
        assert_eq!(
            plain(&t, 24),
            [
                "┌────────┬─────────────┐",
                "│ name   │ description │",
                "├────────┼─────────────┤",
                "│ mdview │ renders ma… │",
                "└────────┴─────────────┘",
            ]
        );
    }

    #[test]
    fn no_width_is_too_small_to_keep_to() {
        let t = table(&[], &[&["alpha", "beta", "漢字漢字", "delta"], &["1", "2", "3", "4"]]);
        for width in 1..60 {
            let lines = plain(&t, width);
            assert_eq!(lines.len(), 5, "{width}");
            for line in lines {
                assert!(visible_width(&line) <= width, "{width}: {line:?}");
            }
        }
    }
}
