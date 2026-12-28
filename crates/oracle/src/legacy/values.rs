//! Keep exact decimals and OCI's lossless timestamp format for optimistic grid updates.
use crate::Result;
use oracle::{
    Row,
    sql_type::{Blob, Clob, Lob, Nclob, OracleType},
};
use std::{fmt::Write, io::Read};

const MAX_CELL: usize = 8 * 1024 * 1024;
const LARGE: &str = "Célula acima de 8 MiB de texto exibido. Use SUBSTR ou DBMS_LOB.SUBSTR.";

fn lob<T: Lob + Read>(mut value: T, binary: bool) -> Result<String> {
    // Character lob sizes are UCS-2 units. Also check the decoded UTF-8 bytes.
    let size = value.size()?;
    let limit = if binary { MAX_CELL / 2 } else { MAX_CELL };
    if size > limit as u64 {
        return Err(LARGE.into());
    }
    let mut data = Vec::with_capacity(size as usize);
    let mut block = vec![0; 96 * 1024];
    loop {
        let n = value
            .read(&mut block)
            .map_err(|e| format!("Falha ao ler LOB do Oracle. {e}"))?;
        if n == 0 {
            break;
        }
        if data.len() + n > limit {
            return Err(LARGE.into());
        }
        data.extend_from_slice(&block[..n]);
    }
    if binary {
        let mut hex = String::with_capacity(data.len() * 2);
        for byte in data {
            write!(&mut hex, "{byte:02X}").unwrap();
        }
        Ok(hex)
    } else {
        String::from_utf8(data).map_err(|_| "O CLOB não contém texto UTF-8 válido.".into())
    }
}

pub(crate) fn row(row: &Row) -> Result<Vec<Option<String>>> {
    let mut cells = Vec::with_capacity(row.column_info().len());
    let mut bytes = 0usize;
    for (i, field) in row.column_info().iter().enumerate() {
        let value = match field.oracle_type() {
            OracleType::CLOB => row
                .get::<_, Option<Clob>>(i)?
                .map(|v| lob(v, false))
                .transpose()?,
            OracleType::NCLOB => row
                .get::<_, Option<Nclob>>(i)?
                .map(|v| lob(v, false))
                .transpose()?,
            OracleType::BLOB => row
                .get::<_, Option<Blob>>(i)?
                .map(|v| lob(v, true))
                .transpose()?,
            OracleType::BFILE => {
                return Err(
                    "O arquivo BFILE deve ser consultado de forma explícita no SQL.".into(),
                );
            }
            _ => row.get::<_, Option<String>>(i)?,
        };
        let len = value.as_ref().map_or(0, String::len);
        if len > MAX_CELL {
            return Err(LARGE.into());
        }
        bytes += len;
        if bytes > 16 * 1024 * 1024 {
            return Err("Linha acima de 16 MiB. Selecione menos colunas.".into());
        }
        cells.push(value);
    }
    Ok(cells)
}
