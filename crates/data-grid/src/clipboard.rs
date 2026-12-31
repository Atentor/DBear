use database::ResultSet;
use std::ops::RangeInclusive;

pub(super) fn shared_tsv(
    grid: &super::DataGrid,
    set: &ResultSet,
    mut order: impl ExactSizeIterator<Item = usize>,
    cols: RangeInclusive<usize>,
    headers: bool,
) -> String {
    if !headers && order.len() == 1 && cols.start() == cols.end() {
        let col = *cols.start();
        return grid
            .shared(col, set.rows[order.next().unwrap()][col].as_deref())
            .unwrap_or("NULL")
            .to_owned();
    }

    let mut text = String::new();
    if headers {
        write_row(
            &mut text,
            set.columns[cols.clone()].iter().map(|s| Some(s.as_str())),
            '\t',
        );
    }
    for (i, row) in order.enumerate() {
        if headers || i > 0 {
            text.push('\n');
        }
        write_row(
            &mut text,
            set.rows[row][cols.clone()]
                .iter()
                .enumerate()
                .map(|(i, value)| grid.shared(*cols.start() + i, value.as_deref())),
            '\t',
        );
    }
    text
}

pub(super) fn write_row<'a>(
    out: &mut String,
    cells: impl ExactSizeIterator<Item = Option<&'a str>>,
    separator: char,
) {
    // A single empty TSV field would be indistinguishable from a final newline.
    let quote_empty = separator == ',' || cells.len() == 1;
    for (i, cell) in cells.enumerate() {
        if i > 0 {
            out.push(separator);
        }
        let Some(value) = cell else {
            if separator == '\t' {
                out.push_str("NULL");
            }
            continue;
        };
        if (quote_empty && value.is_empty()) || value.contains([separator, '"', '\r', '\n']) {
            out.push('"');
            for ch in value.chars() {
                if ch == '"' {
                    out.push('"');
                }
                out.push(ch);
            }
            out.push('"');
        } else {
            out.push_str(value);
        }
    }
}

/// Spreadsheet TSV uses doubled quotes inside quoted fields. Pasting a plain
/// scalar preserves its spelling, including literal quotes and the word NULL.
pub(super) fn parse(text: &str) -> Result<Vec<Vec<String>>, String> {
    if !text.contains(['\t', '\n']) {
        return Ok(vec![vec![text.to_owned()]]);
    }

    let mut chars = text.chars().peekable();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row = Vec::new();
    loop {
        let mut cell = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next() {
                    Some('"') if chars.next_if_eq(&'"').is_some() => cell.push('"'),
                    Some('"') => break,
                    Some(ch) => cell.push(ch),
                    None => return Err("Há uma célula com aspas sem fechamento.".into()),
                }
            }
        } else {
            while let Some(ch) = chars.next_if(|ch| !matches!(ch, '\t' | '\r' | '\n')) {
                cell.push(ch);
            }
        }
        row.push(cell);
        match chars.next() {
            Some('\t') => continue,
            Some('\r') => {
                chars.next_if_eq(&'\n');
            }
            Some('\n') | None => {}
            Some(_) => return Err("Há texto após as aspas de fechamento de uma célula.".into()),
        }
        if let Some(first) = rows.first()
            && row.len() != first.len()
        {
            return Err(format!(
                "A linha {} contém {} colunas. A primeira contém {}.",
                rows.len() + 1,
                row.len(),
                first.len()
            ));
        }
        rows.push(std::mem::take(&mut row));
        if chars.peek().is_none() {
            return Ok(rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tsv(
        set: &ResultSet,
        order: impl ExactSizeIterator<Item = usize>,
        cols: RangeInclusive<usize>,
        headers: bool,
    ) -> String {
        shared_tsv(&crate::DataGrid::default(), set, order, cols, headers)
    }

    fn csv(set: &ResultSet, order: &[usize]) -> String {
        let grid = crate::DataGrid {
            order: crate::RowOrder::Indexed(order.to_vec()),
            ..Default::default()
        };
        let mut bytes = Vec::new();
        grid.write_csv(set, crate::CsvScope::Visible, true, &mut bytes, || Ok(()))
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn sample() -> ResultSet {
        ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: vec!["id".into(), "nome, completo".into(), "a\"b".into()],
            rows: vec![
                vec![Some("1".into()), None, Some(String::new())],
                vec![
                    Some("2".into()),
                    Some("João, \"Jô\"".into()),
                    Some("a\tb\r\nc\nd".into()),
                ],
            ],
        }
    }

    #[test]
    fn csv_keeps_display_order_headers_newlines_null_and_empty_text() {
        let header = "id,\"nome, completo\",\"a\"\"b\"\r\n";
        assert_eq!(csv(&sample(), &[]), header);
        assert_eq!(
            csv(&sample(), &[1, 0]),
            format!("{header}2,\"João, \"\"Jô\"\"\",\"a\tb\r\nc\nd\"\r\n1,,\"\"\r\n")
        );
        let column = ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: vec!["nome".into()],
            rows: vec![vec![Some(String::new())], vec![None]],
        };
        assert_eq!(csv(&column, &[0, 1]), "nome\r\n\"\"\r\n\r\n");
    }

    #[test]
    fn tsv_copies_one_cell_verbatim() {
        assert_eq!(
            tsv(&sample(), [1].into_iter(), 2..=2, false),
            "a\tb\r\nc\nd"
        );
        assert_eq!(
            tsv(&sample(), [1].into_iter(), 1..=1, false),
            "João, \"Jô\""
        );
        assert_eq!(tsv(&sample(), [0].into_iter(), 1..=1, false), "NULL");
        assert_eq!(tsv(&sample(), [0].into_iter(), 2..=2, false), "");
    }

    #[test]
    fn tsv_round_trips_a_rectangle_with_headers_in_display_order() {
        let text = tsv(&sample(), [1, 0].into_iter(), 1..=2, true);
        assert_eq!(
            text,
            "nome, completo\t\"a\"\"b\"\n\"João, \"\"Jô\"\"\"\t\"a\tb\r\nc\nd\"\nNULL\t"
        );
        assert_eq!(
            parse(&text).unwrap(),
            [
                ["nome, completo", "a\"b"],
                ["João, \"Jô\"", "a\tb\r\nc\nd"],
                ["NULL", ""]
            ]
        );
        let column = tsv(&sample(), [1, 0].into_iter(), 2..=2, false);
        assert_eq!(parse(&column).unwrap(), [["a\tb\r\nc\nd"], [""]]);
    }

    #[test]
    fn paste_preserves_literal_scalar_values() {
        for value in ["", " ", " NULL ", "NULL", "\"aspas\"", "001,02", "a\"b"] {
            assert_eq!(parse(value).unwrap(), [[value]]);
        }
    }

    #[test]
    fn paste_accepts_spreadsheet_line_endings_and_empty_fields() {
        for newline in ["\r\n", "\n"] {
            let text = format!("\t\"um\tcampo\"\t{newline}NULL\t\t3{newline}");
            assert_eq!(
                parse(&text).unwrap(),
                [["", "um\tcampo", ""], ["NULL", "", "3"]]
            );
        }
        assert_eq!(parse("A\n\nB\n").unwrap(), [["A"], [""], ["B"]]);
    }

    #[test]
    fn paste_rejects_malformed_blocks_instead_of_shifting_cells() {
        for invalid in ["a\t\"b", "\"x\"y\tb", "a\tb\nc", "a\nb\tc"] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
    }
}
