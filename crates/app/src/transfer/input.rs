//! File parsing is local. Keep quoted empty fields distinct from SQL NULL.
//! Never coerce JSON numbers through floating point, including large IDs.
use data_grid::TransferFormat;
use database::ResultSet;
use serde::{
    Deserialize,
    de::{Error, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufRead, Read},
    sync::atomic::{AtomicBool, Ordering},
};

const BYTES: usize = 8 * 1024 * 1024;
const CELLS: usize = 100_000;
const COLS: usize = 2048;
pub(super) type Row = Vec<Option<String>>;

pub(super) struct Batch {
    pub columns: Vec<String>,
    pub rows: Vec<(usize, Row)>,
    pub rejected: Vec<String>,
    pub next: Option<usize>,
    used: usize,
}

impl Batch {
    fn new(columns: Vec<String>) -> Result<Self, String> {
        if columns.is_empty()
            || columns.len() > COLS
            || columns
                .iter()
                .any(|c| c.is_empty() || c.len() > 1024 || c.contains(['\0', '\n', '\r']))
            || columns.iter().collect::<BTreeSet<_>>().len() != columns.len()
        {
            return Err(
                "Use até 2.048 nomes de coluna distintos e não vazios de até 1.024 bytes.".into(),
            );
        }
        Ok(Self {
            columns,
            rows: vec![],
            rejected: vec![],
            next: None,
            used: 0,
        })
    }
    fn push(&mut self, n: usize, row: &Row) -> bool {
        if row.len() != self.columns.len() {
            self.rejected.push(format!(
                "Registro {n} · esperadas {} colunas, recebidas {}",
                self.columns.len(),
                row.len()
            ));
            return true;
        }
        let size = row.iter().flatten().map(String::len).sum::<usize>();
        if self.used + size > BYTES || (self.rows.len() + 1) * row.len() > CELLS {
            self.next = Some(n);
            return false;
        }
        self.rows.push((n, row.clone()));
        self.used += size;
        true
    }
    fn finish(self) -> Result<Self, String> {
        if self.rows.is_empty() && self.rejected.is_empty() {
            Err(if self.next.is_some() {
                "O registro ultrapassa o limite de 8 MiB."
            } else {
                "Não há registros no intervalo solicitado."
            }
            .into())
        } else {
            Ok(self)
        }
    }
    pub fn from_grid(set: &ResultSet, first: usize, count: usize) -> Result<Self, String> {
        let mut batch = Self::new(set.columns.clone())?;
        for (i, row) in set.rows.iter().enumerate().skip(first - 1) {
            if i >= first - 1 + count {
                batch.next = Some(i + 1);
                break;
            }
            if !batch.push(i + 1, row) {
                break;
            }
        }
        batch.finish()
    }
}

struct JsonRow(BTreeMap<String, Option<String>>);

impl<'de> Deserialize<'de> for JsonRow {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = JsonRow;
            fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                fmt.write_str("objeto JSON")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsonRow, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((name, value)) = map.next_entry::<String, &'de RawValue>()? {
                    let raw = value.get();
                    let value = if raw == "null" {
                        None
                    } else if raw.starts_with('"') {
                        Some(serde_json::from_str(raw).map_err(A::Error::custom)?)
                    } else {
                        Some(raw.to_string())
                    };
                    if fields.insert(name, value).is_some() {
                        return Err(A::Error::custom("chave duplicada"));
                    }
                    if fields.len() > COLS {
                        return Err(A::Error::custom("colunas em excesso"));
                    }
                }
                Ok(JsonRow(fields))
            }
        }
        d.deserialize_map(Object)
    }
}

fn fields(line: &[u8], delimiter: u8) -> Result<Row, String> {
    let mut fields = vec![];
    let mut i = 0;
    loop {
        if fields.len() >= COLS {
            return Err("Mais de 2.048 colunas.".into());
        }
        let quoted = line.get(i) == Some(&b'"');
        let mut field = Vec::new();
        if quoted {
            i += 1;
            loop {
                let c = *line.get(i).ok_or("Campo entre aspas incompleto.")?;
                i += 1;
                if c == b'"' {
                    if line.get(i) != Some(&b'"') {
                        break;
                    }
                    i += 1;
                }
                field.push(c);
            }
        } else {
            while i < line.len() && line[i] != delimiter {
                if matches!(line[i], b'"' | b'\r' | b'\n') {
                    return Err("Aspas ou quebra de linha em campo sem aspas.".into());
                }
                field.push(line[i]);
                i += 1;
            }
        }
        let text = String::from_utf8(field).map_err(|_| "O arquivo deve utilizar UTF-8.")?;
        fields.push((quoted || !text.is_empty()).then_some(text));
        if i == line.len() {
            return Ok(fields);
        }
        if line[i] != delimiter {
            return Err("Conteúdo inesperado após o fechamento das aspas.".into());
        }
        i += 1;
    }
}

fn record(reader: &mut impl BufRead, csv: bool) -> Result<Option<Vec<u8>>, String> {
    let mut raw = Vec::new();
    let mut quoted = false;
    loop {
        let start = raw.len();
        let size = reader
            .by_ref()
            .take((BYTES + 1 - start) as u64)
            .read_until(b'\n', &mut raw)
            .map_err(|e| e.to_string())?;
        if size == 0 {
            if quoted {
                return Err("Campo entre aspas incompleto.".into());
            }
            return Ok(None);
        }
        if raw.len() > BYTES {
            return Err("Um registro ultrapassa 8 MiB. Reduza o tamanho da linha.".into());
        }
        if csv && raw[start..].iter().filter(|b| **b == b'"').count() % 2 != 0 {
            quoted = !quoted;
        }
        if !quoted {
            if raw.last() == Some(&b'\n') {
                raw.pop();
            }
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
            return Ok(Some(raw));
        }
    }
}

pub(super) fn read(
    reader: impl io::Read,
    format: TransferFormat,
    header: bool,
    first: usize,
    count: usize,
    cancel: &AtomicBool,
) -> Result<Batch, String> {
    let mut input = io::BufReader::with_capacity(64 * 1024, reader);
    if input
        .fill_buf()
        .map_err(|e| e.to_string())?
        .starts_with(b"\xef\xbb\xbf")
    {
        input.consume(3);
    }
    let sep = format.separator();
    let mut batch = None;
    if let Some(sep) = sep
        && header
    {
        let raw = record(&mut input, true)?.ok_or("Arquivo sem cabeçalho.")?;
        batch = Some(Batch::new(
            fields(&raw, sep)?
                .into_iter()
                .map(Option::unwrap_or_default)
                .collect(),
        )?);
    }
    let mut n = 0;
    while let Some(line) = record(&mut input, sep.is_some())? {
        if cancel.load(Ordering::Relaxed) {
            return Err("Leitura cancelada.".into());
        }
        n += 1;
        if n < first {
            continue;
        }
        if n >= first.saturating_add(count) {
            if let Some(b) = &mut batch {
                b.next = Some(n);
            }
            break;
        }
        let row = if let Some(sep) = sep {
            let row = fields(&line, sep).map_err(|reason| format!("Registro {n} · {reason}"))?;
            if batch.is_none() {
                batch = Some(Batch::new(
                    (1..=row.len()).map(|i| format!("Coluna {i}")).collect(),
                )?);
            }
            row
        } else {
            let JsonRow(map) = serde_json::from_slice(&line).map_err(|e| {
                format!(
                    "Objeto JSON inválido no registro {n}, coluna {}.",
                    e.column()
                )
            })?;
            if batch.is_none() {
                batch = Some(Batch::new(map.keys().cloned().collect())?);
            }
            let b = batch.as_mut().unwrap();
            if b.columns.iter().ne(map.keys()) {
                b.rejected.push(format!(
                    "Registro {n} · conjunto de chaves diferente do primeiro objeto."
                ));
                continue;
            }
            map.into_values().collect()
        };
        if !batch.as_mut().unwrap().push(n, &row) {
            break;
        }
    }
    batch
        .ok_or("Arquivo sem registros no intervalo solicitado.")?
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_empty_null_multiline_and_boundaries() {
        let input =
            &b"\xef\xbb\xbfid;empty;missing;memo\r\n1;\"\";;\"a\r\nb\"\"!\"\r\n2;z;w;last\r\n"[..];
        let read_batch = |n| {
            read(
                input,
                TransferFormat::Semicolon,
                true,
                n,
                1,
                &AtomicBool::new(false),
            )
            .unwrap()
        };
        let first = read_batch(1);
        assert_eq!(first.columns, ["id", "empty", "missing", "memo"]);
        assert_eq!(
            first.rows[0].1,
            [
                Some("1".into()),
                Some("".into()),
                None,
                Some("a\r\nb\"!".into())
            ]
        );
        assert_eq!(first.next, Some(2));
        let last = read_batch(2);
        assert_eq!(last.rows[0].1[0].as_deref(), Some("2"));
        assert_eq!(last.next, None);
    }

    #[test]
    fn jsonl_exact_large_numbers_missing_and_duplicate_keys() {
        let parse = |s: &str| {
            read(
                s.as_bytes(),
                TransferFormat::JsonLines,
                false,
                1,
                10,
                &AtomicBool::new(false),
            )
        };
        let batch = parse("{\"b\":null,\"a\":123456789123456789.00010}\n{\"a\":\"1\"}\n").unwrap();
        assert_eq!(
            batch.rows[0].1,
            [Some("123456789123456789.00010".into()), None]
        );
        assert_eq!(batch.rejected.len(), 1);
        assert!(parse("{\"a\":1,\"a\":2}").is_err());
    }

    #[test]
    fn malformed_or_partial_input_never_reaches_staging() {
        for text in ["a,a\n1,2", "a\n\"unfinished", "a\n\"abc\"xyz", "a\nb\"c\""] {
            assert!(
                read(
                    text.as_bytes(),
                    TransferFormat::Csv,
                    true,
                    1,
                    10,
                    &AtomicBool::new(false)
                )
                .is_err()
            );
        }
    }
}
