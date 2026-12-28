use super::{DataGrid, ResultSet};
use std::io::{self, Write};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CsvScope {
    Visible,
    Selection,
    All,
}

impl DataGrid {
    pub fn csv_count(&self, scope: CsvScope) -> usize {
        if scope == CsvScope::Selection {
            self.selection.rows.len()
        } else {
            self.order.len()
        }
    }

    pub fn exported(&mut self, count: usize) {
        self.status = Some(Ok(format!("CSV salvo com {count} linhas.")));
    }

    /// The caller owns a buffered destination and can stop between records.
    /// Each cursor page calls this method separately, without retaining the CSV.
    pub fn write_csv(
        &self,
        set: &ResultSet,
        scope: CsvScope,
        header: bool,
        out: &mut impl Write,
        mut progress: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if scope == CsvScope::Selection {
            let selected = &self.selection;
            if header {
                record(
                    out,
                    selected.cols.iter().map(|&i| Some(set.columns[i].as_str())),
                )?;
            }
            for &r in &selected.rows {
                record(
                    out,
                    selected.cols.iter().map(|&c| {
                        if self.in_range(r, c) {
                            set.rows[self.order.row(r)][c].as_deref()
                        } else {
                            Some("")
                        }
                    }),
                )?;
                progress()?;
            }
        } else {
            if header {
                record(out, set.columns.iter().map(|v| Some(v.as_str())))?;
            }
            let write = |row: &Vec<Option<String>>| {
                record(out, row.iter().map(Option::as_deref))?;
                progress()
            };
            if scope == CsvScope::Visible {
                self.order
                    .iter()
                    .map(|i| &set.rows[i])
                    .try_for_each(write)?;
            } else {
                set.rows.iter().try_for_each(write)?;
            }
        }
        Ok(())
    }
}

fn record<'a>(
    out: &mut impl Write,
    cells: impl Iterator<Item = Option<&'a str>>,
) -> io::Result<()> {
    for (i, cell) in cells.enumerate() {
        if i != 0 {
            out.write_all(b",")?;
        }
        let Some(value) = cell else { continue };
        if value.is_empty() || value.contains([',', '"', '\r', '\n']) {
            out.write_all(b"\"")?;
            for (n, part) in value.split('"').enumerate() {
                if n != 0 {
                    out.write_all(b"\"\"")?;
                }
                out.write_all(part.as_bytes())?;
            }
            out.write_all(b"\"")?;
        } else {
            out.write_all(value.as_bytes())?;
        }
    }
    // A trailing single-column NULL is a real record.
    out.write_all(b"\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_respects_sorting_and_unselected_cells() {
        let set = ResultSet {
            columns: vec!["id".into(), "valor".into()],
            rows: vec![
                vec![Some("1".into()), None],
                vec![Some("2".into()), Some("abc".into())],
            ],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        grid.prepare(&set);
        grid.order = crate::RowOrder::Indexed(vec![1, 0]);
        grid.select((0, 0), false);
        grid.pick((1, 1), crate::selection::Axis::Cell, false, true);
        let mut out = Vec::new();
        grid.write_csv(&set, CsvScope::Selection, true, &mut out, || Ok(()))
            .unwrap();
        assert_eq!(out, b"id,valor\r\n2,\"\"\r\n\"\",\r\n");
    }
}
