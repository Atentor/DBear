use super::{DataGrid, GridTarget, ResultSet};
use std::io::{self, Write};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferFormat {
    #[default]
    Csv,
    Semicolon,
    Tab,
    JsonLines,
}

impl TransferFormat {
    pub fn separator(self) -> Option<u8> {
        match self {
            Self::Csv => Some(b','),
            Self::Semicolon => Some(b';'),
            Self::Tab => Some(b'\t'),
            Self::JsonLines => None,
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Self::Tab => "tsv",
            Self::JsonLines => "jsonl",
            _ => "csv",
        }
    }
    pub fn picker(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(self, Self::Csv, "CSV · vírgula");
            ui.selectable_value(self, Self::Semicolon, "CSV · ponto e vírgula");
            ui.selectable_value(self, Self::Tab, "TSV");
            ui.selectable_value(self, Self::JsonLines, "JSONL");
        });
    }
}

pub type ImportRows = Vec<Vec<(usize, Option<String>)>>;

/// Preserve the textual representation of exact decimals, timestamps and
/// identifiers. Final casts, foreign keys, ACLs and triggers belong to the DB.
pub fn validate_import(
    column: &database::GridColumn,
    value: Option<&str>,
) -> Result<(), &'static str> {
    if column.generated {
        return Err("coluna gerada");
    }
    let Some(text) = value else {
        return if column.nullable {
            Ok(())
        } else {
            Err("coluna não aceita NULL")
        };
    };
    if text.contains('\0') {
        return Err("caractere nulo");
    }
    let kind = column
        .data_type
        .split('(')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        "int2" | "smallint" if text.parse::<i16>().is_err() => Err("inteiro de 16 bits inválido"),
        "int" | "int4" | "integer" if text.parse::<i32>().is_err() => {
            Err("inteiro de 32 bits inválido")
        }
        "int8" | "bigint" if text.parse::<i64>().is_err() => Err("inteiro de 64 bits inválido"),
        "boolean" | "bool"
            if !matches!(
                text.to_ascii_lowercase().as_str(),
                "t" | "true" | "f" | "false" | "0" | "1" | "yes" | "no" | "on" | "off"
            ) =>
        {
            Err("booleano inválido")
        }
        "number" | "numeric" | "decimal" | "money" | "smallmoney"
            if super::numeric::parse(text).is_none() =>
        {
            Err("número inválido")
        }
        "jsonb" | "json" if serde_json::from_str::<serde_json::Value>(text).is_err() => {
            Err("JSON inválido")
        }
        _ => Ok(()),
    }
}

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
        self.status = Some(Ok(format!("Arquivo salvo com {count} linhas.")));
    }

    pub fn stage_import(
        &mut self,
        set: &mut ResultSet,
        target: &GridTarget,
        rows: ImportRows,
    ) -> Result<(), String> {
        if self.dirty() || self.uncertain || target.columns.len() != set.columns.len() {
            return Err("Confira o resultado e resolva as alterações pendentes.".into());
        }
        if rows.is_empty()
            || rows.iter().any(|row| {
                row.is_empty()
                    || row
                        .iter()
                        .any(|(i, _)| target.columns.get(*i).is_none_or(|c| c.generated))
            })
        {
            return Err("Mapeamento vazio ou coluna protegida.".into());
        }
        self.prepare(set);
        let first = set.rows.len();
        for row in rows {
            let r = self.changes.add(set, target, None);
            for (col, value) in row {
                self.changes.put(set, r, col, value);
            }
        }
        self.search.clear();
        self.exact = None;
        self.sorting = None;
        self.row_count = set.rows.len();
        self.reorder(set);
        self.select((first, 0), false);
        self.reveal = true;
        self.status = Some(Ok(format!(
            "{} linhas locais. Revise e salve a grade para inserir.",
            self.row_count - first
        )));
        Ok(())
    }

    /// The caller owns a buffered destination and can stop between records.
    /// Each cursor page calls this method separately, without retaining the CSV.
    pub fn write_csv(
        &self,
        set: &ResultSet,
        scope: CsvScope,
        header: bool,
        out: &mut impl Write,
        progress: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.write_rows(set, scope, TransferFormat::Csv, header, out, progress)
    }

    pub fn write_rows(
        &self,
        set: &ResultSet,
        scope: CsvScope,
        format: TransferFormat,
        header: bool,
        out: &mut impl Write,
        mut progress: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        // A truncated page must never shift a mask, silently drop JSON
        // fields or panic while indexing an earlier grid selection.
        if set.rows.iter().any(|row| row.len() != set.columns.len())
            || scope != CsvScope::All && self.order.iter().any(|r| r >= set.rows.len())
            || scope == CsvScope::Selection
                && (self.selection.rows.iter().any(|&r| r >= self.order.len())
                    || self.selection.cols.iter().any(|&c| c >= set.columns.len()))
        {
            return Err(io::Error::other(
                "A estrutura da página mudou ou está incompleta. Atualize a grade.",
            ));
        }
        let columns: Vec<_> = if scope == CsvScope::Selection {
            self.selection
                .cols
                .iter()
                .map(|&i| set.columns[i].as_str())
                .collect()
        } else {
            set.columns.iter().map(String::as_str).collect()
        };
        let delimiter = format.separator();
        if let Some(separator) = delimiter {
            if header {
                record(out, columns.iter().copied().map(Some), separator)?;
            }
        } else if columns
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != columns.len()
        {
            return Err(io::Error::other(
                "O JSONL exige nomes de colunas distintos. Dê aliases únicos à consulta.",
            ));
        }
        if scope == CsvScope::Selection {
            let selected = &self.selection;
            for &r in &selected.rows {
                write_row(
                    out,
                    &columns,
                    delimiter,
                    selected.cols.iter().map(|&c| {
                        if self.in_range(r, c) {
                            self.shared(c, set.rows[self.order.row(r)][c].as_deref())
                        } else {
                            Some("")
                        }
                    }),
                )?;
                progress()?;
            }
        } else {
            let write = |row: &Vec<Option<String>>| {
                write_row(
                    out,
                    &columns,
                    delimiter,
                    row.iter()
                        .enumerate()
                        .map(|(col, value)| self.shared(col, value.as_deref())),
                )?;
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

fn write_row<'a>(
    out: &mut impl Write,
    columns: &[&str],
    delimiter: Option<u8>,
    cells: impl Iterator<Item = Option<&'a str>>,
) -> io::Result<()> {
    if let Some(separator) = delimiter {
        return record(out, cells, separator);
    }
    out.write_all(b"{")?;
    for (i, (name, value)) in columns.iter().zip(cells).enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        serde_json::to_writer(&mut *out, name)?;
        out.write_all(b":")?;
        serde_json::to_writer(&mut *out, &value)?;
    }
    out.write_all(b"}\n")
}

fn record<'a>(
    out: &mut impl Write,
    cells: impl Iterator<Item = Option<&'a str>>,
    separator: u8,
) -> io::Result<()> {
    for (i, cell) in cells.enumerate() {
        if i != 0 {
            out.write_all(&[separator])?;
        }
        let Some(value) = cell else { continue };
        if value.is_empty() || value.contains([separator as char, '"', '\r', '\n']) {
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
    fn mssql_export_rejects_partial_rows_and_invalid_selection_before_writing() {
        let mut set = ResultSet {
            columns: vec!["id".into(), "segredo".into()],
            rows: vec![vec![Some("1".into()), Some("oculto".into())]],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        grid.prepare(&set);
        grid.select((0, 1), false);
        grid.masked.insert(1);
        set.rows[0].remove(0);
        for scope in [CsvScope::Selection, CsvScope::Visible, CsvScope::All] {
            for format in [TransferFormat::Csv, TransferFormat::JsonLines] {
                let mut bytes = vec![];
                assert!(
                    grid.write_rows(&set, scope, format, true, &mut bytes, || Ok(()))
                        .is_err()
                );
                assert!(bytes.is_empty());
            }
        }
        set.columns.pop();
        assert!(
            grid.write_csv(&set, CsvScope::Selection, true, &mut vec![], || Ok(()))
                .is_err()
        );
        set.rows.clear();
        assert!(
            grid.write_csv(&set, CsvScope::Visible, true, &mut vec![], || Ok(()))
                .is_err()
        );
    }

    #[test]
    fn masks_follow_physical_columns_in_clipboard_and_every_export_scope() {
        let set = ResultSet {
            columns: vec!["id".into(), "cpf".into()],
            rows: vec![
                vec![Some("1".into()), Some("sensitive".into())],
                vec![Some("2".into()), None],
            ],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        grid.prepare(&set);
        grid.masked.insert(1);
        grid.select((0, 1), false);
        assert_eq!(grid.selection_text(&set, false, '\t'), "****");
        let tsv = crate::clipboard::shared_tsv(&grid, &set, 0..2, 0..=1, true);
        assert!(tsv.contains("1\t****"));
        assert!(!tsv.contains("sensitive"));
        grid.select((0, 0), false);
        grid.select((1, 1), true);
        for scope in [CsvScope::Visible, CsvScope::Selection, CsvScope::All] {
            let mut out = Vec::new();
            grid.write_csv(&set, scope, false, &mut out, || Ok(()))
                .unwrap();
            assert_eq!(out, b"1,****\r\n2,\r\n");
            out.clear();
            grid.write_rows(
                &set,
                scope,
                TransferFormat::JsonLines,
                false,
                &mut out,
                || Ok(()),
            )
            .unwrap();
            assert_eq!(
                out,
                b"{\"id\":\"1\",\"cpf\":\"****\"}\n{\"id\":\"2\",\"cpf\":null}\n"
            );
        }
        assert_eq!(set.rows[0][1].as_deref(), Some("sensitive"));
    }
    #[test]
    fn jsonl_and_delimiters_keep_text_precision_and_nulls() {
        let set = ResultSet {
            columns: vec!["id".into(), "v".into(), "text".into()],
            rows: vec![vec![Some("000123.000".into()), None, Some("a;b".into())]],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        grid.prepare(&set);
        let mut out = vec![];
        grid.write_rows(
            &set,
            CsvScope::Visible,
            TransferFormat::JsonLines,
            true,
            &mut out,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(
            out,
            b"{\"id\":\"000123.000\",\"v\":null,\"text\":\"a;b\"}\n"
        );
        out.clear();
        grid.write_rows(
            &set,
            CsvScope::All,
            TransferFormat::Semicolon,
            false,
            &mut out,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(out, b"000123.000;;\"a;b\"\r\n");
    }
    #[test]
    fn stage_preserves_default_null_empty_and_original_rows() {
        let mut set = ResultSet {
            columns: vec!["id".into(), "memo".into(), "etc".into()],
            ..Default::default()
        };
        let target = GridTarget {
            schema: "s".into(),
            oid: 1,
            table: "t".into(),
            columns: set
                .columns
                .iter()
                .enumerate()
                .map(|(i, name)| database::GridColumn {
                    name: name.clone(),
                    attnum: i as i16 + 1,
                    key: i == 0,
                    nullable: i > 0,
                    generated: i == 0,
                    defaulted: i == 0,
                    data_type: "text".into(),
                })
                .collect(),
        };
        let mut grid = DataGrid::default();
        assert!(
            grid.stage_import(&mut set, &target, vec![vec![(0, None)]])
                .is_err()
        );
        assert!(set.rows.is_empty());
        let values = vec![(1, Some(String::new())), (2, None)];
        grid.stage_import(&mut set, &target, vec![values.clone()])
            .unwrap();
        let batch = grid.batch(&set, &target).unwrap();
        assert!(
            matches!(&batch.changes[..],[database::GridChange::Insert{values:v}] if *v==values)
        );
        grid.changes.revert(&mut set);
        assert!(set.rows.is_empty());
    }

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
