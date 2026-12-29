//! Text format exposed by the grid. Keep NUMBER in Oracle's decimal representation.
use crate::{Failure, Operation, Result};
use oracledb::{self as ora, JsonValue, Row};
use std::io::Read;

const MAX_CELL: usize = 8 * 1024 * 1024;
const LARGE_CELL: &str = "Célula acima de 8 MiB de texto exibido. Selecione apenas as colunas necessárias ou use SUBSTR ou DBMS_LOB.SUBSTR.";
pub(super) const MAX_ROW: usize = 16 * 1024 * 1024;
pub(super) const LARGE_ROW: &str = "Linha acima de 16 MiB. Selecione menos colunas.";

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(2 * bytes.len());
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn json(value: &JsonValue) -> String {
    use JsonValue::*;
    match value {
        Null => "null".into(),
        String(s) => quote(s),
        Boolean(b) => b.to_string(),
        Number(n) => n.to_string(),
        BinaryDouble(n) if n.is_finite() => n.to_string(),
        BinaryFloat(n) if n.is_finite() => n.to_string(),
        BinaryDouble(n) => quote(&n.to_string()),
        BinaryFloat(n) => quote(&n.to_string()),
        JsonObject(object) => {
            let mut entries: Vec<_> = object.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            format!(
                "{{{}}}",
                entries
                    .iter()
                    .map(|(k, v)| format!("{}:{}", quote(k), json(v)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        JsonArray(array) => format!("[{}]", array.iter().map(json).collect::<Vec<_>>().join(",")),
        Raw(bytes) | JsonId(bytes) => quote(&hex(bytes)),
        Timestamp(t) => quote(&t.to_string()),
        IntervalDS(t) => quote(&t.to_string()),
        IntervalYM(t) => quote(&t.to_string()),
        Vector(v) => quote(&format!("{v:?}")),
    }
}

pub(super) fn minimum_lob_bytes(lob: &mut ora::Lob) -> Result<usize> {
    let size = lob.get_size()?;
    let bytes = if lob.db_type() == ora::DB_TYPE_BLOB {
        size.saturating_mul(2)
    } else {
        size
    };
    if bytes > MAX_CELL {
        return Err(LARGE_CELL.into());
    }
    Ok(bytes)
}

pub(super) fn lob(mut lob: ora::Lob, op: Option<&Operation>) -> Result<String> {
    // The driver returns UTF-8 for character LOBs. Oracle's length counts
    // UCS-2 units, so check both the advertised size and the bytes read.
    let binary = lob.db_type() == ora::DB_TYPE_BLOB;
    let limit = if binary { MAX_CELL / 2 } else { MAX_CELL };
    minimum_lob_bytes(&mut lob)?;
    let size = lob.get_size()?;
    if size == 0 {
        return Ok(String::new());
    }
    let mut bytes = Vec::with_capacity(size);
    let mut block = vec![0; (if binary { size } else { size * 3 }).min(96 * 1024)];
    loop {
        if let Some(op) = op {
            op.check()?;
        }
        let n = lob
            .read(&mut block)
            .map_err(|err| match err.downcast::<ora::Error>() {
                Ok(driver) => Failure::Driver(driver),
                Err(err) => format!("Falha ao ler LOB. {err}").into(),
            })?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > limit {
            return Err(LARGE_CELL.into());
        }
        bytes.extend_from_slice(&block[..n]);
    }
    if binary {
        if bytes.len() != size {
            return Err("O Oracle retornou um BLOB incompleto.".into());
        }
        Ok(hex(&bytes))
    } else {
        let mut value =
            String::from_utf8(bytes).map_err(|_| "O CLOB não contém texto UTF-8 válido.")?;
        if value.encode_utf16().count() != size {
            return Err("O Oracle retornou um CLOB incompleto.".into());
        }
        value.shrink_to_fit();
        Ok(value)
    }
}

pub(super) fn row(row: Row) -> Result<Vec<Option<String>>> {
    decode(row, |_, value| lob(value, None))
}

pub(super) fn decode(
    mut row: Row,
    mut read_lob: impl FnMut(usize, ora::Lob) -> Result<String>,
) -> Result<Vec<Option<String>>> {
    let mut cells = Vec::with_capacity(row.columns().len());
    let mut bytes = 0;
    for i in 0..row.columns().len() {
        let ty = row.columns()[i].db_type();
        let value = if ty.is_date_type() {
            row.get::<Option<ora::OracleTimestamp>>(i)?
                .map(|v| v.to_string())
        } else if ty == ora::DB_TYPE_CLOB || ty == ora::DB_TYPE_NCLOB || ty == ora::DB_TYPE_BLOB {
            row.take::<Option<ora::Lob>>(i)?
                .map(|v| read_lob(i, v))
                .transpose()?
        } else if ty.is_binary_type() {
            let data = row.get::<Option<&[u8]>>(i)?;
            if data.is_some_and(|d| d.len() > MAX_CELL / 2) {
                return Err(LARGE_CELL.into());
            }
            data.map(hex)
        } else if ty == ora::DB_TYPE_BOOLEAN {
            row.get::<Option<bool>>(i)?.map(|v| v.to_string())
        } else if ty == ora::DB_TYPE_BINARY_DOUBLE {
            row.get::<Option<f64>>(i)?.map(|v| v.to_string())
        } else if ty == ora::DB_TYPE_BINARY_FLOAT {
            row.get::<Option<f32>>(i)?.map(|v| v.to_string())
        } else if ty == ora::DB_TYPE_INTERVAL_DS {
            row.get::<Option<ora::OracleIntervalDS>>(i)?
                .map(|v| v.to_string())
        } else if ty == ora::DB_TYPE_INTERVAL_YM {
            row.get::<Option<ora::OracleIntervalYM>>(i)?
                .map(|v| v.to_string())
        } else if ty == ora::DB_TYPE_JSON {
            row.get::<Option<JsonValue>>(i)?.as_ref().map(json)
        } else if ty == ora::DB_TYPE_VECTOR {
            row.get::<Option<ora::Vector>>(i)?.map(|v| format!("{v:?}"))
        } else {
            row.take::<Option<String>>(i)?
        };
        let len = value.as_ref().map_or(0, String::len);
        if len > MAX_CELL {
            return Err(LARGE_CELL.into());
        }
        bytes += len;
        if bytes > MAX_ROW {
            return Err(LARGE_ROW.into());
        }
        cells.push(value);
    }
    Ok(cells)
}

#[test]
fn preserves_json_numeric_precision_and_strings() {
    let doc = JsonValue::JsonArray(vec![
        JsonValue::String("a \"b\"".into()),
        JsonValue::Number("123456789012345678901234.56".parse().unwrap()),
        JsonValue::Null,
    ]);
    assert_eq!(
        json(&doc),
        r#"["a \"b\"",123456789012345678901234.56,null]"#
    );
    assert_eq!(hex(&[0, 1, 254]), "0001FE");
}
