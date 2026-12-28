//! Keep exact decimals and OCI's lossless timestamp format for optimistic grid updates.
use crate::Result;
use oracle::{
    Row,
    io::SeekInChars,
    sql_type::{Blob, Clob, Lob, Nclob, OracleType},
};
use std::io::{self, Read};

const MAX_CELL: usize = 8 * 1024 * 1024;
const LARGE: &str = "Célula acima de 8 MiB de texto exibido. Use SUBSTR ou DBMS_LOB.SUBSTR.";

fn read_error(error: io::Error) -> String {
    format!("Falha ao ler LOB do Oracle. {error}")
}

pub(super) fn clob(size: u64, mut value: impl Read + SeekInChars) -> Result<String> {
    if size > MAX_CELL as u64 {
        return Err(LARGE.into());
    }
    // At most three UTF-8 bytes per UTF-16 unit. Leave room for one
    // complete character across the byte limit so it can't be split.
    let mut data = vec![0; (size as usize * 3).min(MAX_CELL + 4)];
    let mut bytes = 0;
    let mut units = 0;
    while units < size {
        let n = value.read(&mut data[bytes..]).map_err(read_error)?;
        if n == 0 {
            return Err("O Oracle retornou um CLOB incompleto.".into());
        }
        bytes += n;
        if bytes > MAX_CELL {
            return Err(LARGE.into());
        }
        // The driver tracks the position locally in the same units as
        // Lob::size. Don't issue another OCI read just to discover EOF.
        units = value.stream_position_in_chars().map_err(read_error)?;
    }
    data.truncate(bytes);
    data.shrink_to_fit();
    String::from_utf8(data).map_err(|_| "O CLOB não contém texto UTF-8 válido.".into())
}

fn blob(size: u64, mut value: impl Read) -> Result<String> {
    if size > (MAX_CELL / 2) as u64 {
        return Err(LARGE.into());
    }
    let mut data = vec![0; size as usize];
    value.read_exact(&mut data).map_err(read_error)?;
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut hex = String::with_capacity(data.len() * 2);
    for byte in data {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 15) as usize] as char);
    }
    Ok(hex)
}

pub(crate) fn row(row: &Row) -> Result<Vec<Option<String>>> {
    let mut cells = Vec::with_capacity(row.column_info().len());
    let mut bytes = 0usize;
    for (i, field) in row.column_info().iter().enumerate() {
        let value = match field.oracle_type() {
            OracleType::CLOB => row
                .get::<_, Option<Clob>>(i)?
                .map(|v| clob(v.size()?, v))
                .transpose()?,
            OracleType::NCLOB => row
                .get::<_, Option<Nclob>>(i)?
                .map(|v| clob(v.size()?, v))
                .transpose()?,
            OracleType::BLOB => row
                .get::<_, Option<Blob>>(i)?
                .map(|v| blob(v.size()?, v))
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Text<'a> {
        chunks: std::slice::Iter<'a, &'a str>,
        units: u64,
    }

    impl Read for Text<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let chunk = self.chunks.next().expect("unexpected read past the end");
            buf[..chunk.len()].copy_from_slice(chunk.as_bytes());
            self.units += chunk.encode_utf16().count() as u64;
            Ok(chunk.len())
        }
    }

    impl SeekInChars for Text<'_> {
        fn seek_in_chars(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
            assert_eq!(pos, io::SeekFrom::Current(0));
            Ok(self.units)
        }
    }

    fn text<'a>(chunks: &'a [&'a str]) -> Text<'a> {
        Text {
            chunks: chunks.iter(),
            units: 0,
        }
    }

    #[test]
    fn clob_stops_at_the_advertised_utf16_length() {
        assert_eq!(clob(0, text(&[])).unwrap(), "");
        assert_eq!(clob(5, text(&["aç", "界", "🐻"])).unwrap(), "aç界🐻");
        assert!(clob(3, text(&["ab", ""])).is_err());
        assert!(clob(u64::MAX, text(&[])).is_err());
    }

    #[test]
    fn clob_checks_the_utf8_limit_without_splitting_a_character() {
        let prefix = "x".repeat(MAX_CELL - 4);
        let units = prefix.len() as u64 + 2;
        let exact = clob(units, text(&[&prefix, "🐻"])).unwrap();
        assert_eq!(exact.len(), MAX_CELL);
        assert!(exact.ends_with('🐻'));
        let err = clob(units + 1, text(&[&prefix, "a", "🐻"])).unwrap_err();
        assert_eq!(err.to_string(), LARGE);
    }

    #[test]
    fn blob_reads_exact_bytes_and_limits_the_displayed_hex() {
        assert_eq!(blob(0, io::empty()).unwrap(), "");
        assert_eq!(blob(4, &[0, 15, 171, 255][..]).unwrap(), "000FABFF");
        assert!(blob(2, &[1][..]).is_err());
        let err = blob((MAX_CELL / 2 + 1) as u64, io::empty()).unwrap_err();
        assert_eq!(err.to_string(), LARGE);
    }
}
