//! Both transports drain DBMS_OUTPUT in the same session as the user's block.
use crate::{Failure, Operation, Result};
use oracledb::{Connection, DB_TYPE_CLOB, Lob};
use std::io::Read;

pub(crate) const MAX_LINES: i32 = 1000;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINE: usize = 32767;
pub(crate) const LIMIT: &str = "Saída DBMS_OUTPUT limitada a 1.000 linhas ou 1 MiB.\n";
pub(crate) const GET_LINE: &str = "BEGIN SYS.DBMS_OUTPUT.GET_LINE(:line,:status); END;";

// One query for the entire batch, including empty lines. Oracle CLOB lengths
// are in UTF-16 units. Limit the transfer even for DBMS_OUTPUT.ENABLE(NULL).
pub(crate) const BUFFERED: &str = r#"
    DECLARE
        lines SYS.DBMS_OUTPUT.CHARARR;
        n PLS_INTEGER := 1000;
        units PLS_INTEGER := 0;
        buf CLOB;
    BEGIN
        SYS.DBMS_OUTPUT.GET_LINES(lines, n);
        IF n > 0 THEN
            SYS.DBMS_LOB.CREATETEMPORARY(buf, TRUE, SYS.DBMS_LOB.CALL);
            FOR i IN 1..n LOOP
                IF lines(i) IS NOT NULL THEN
                    SYS.DBMS_LOB.WRITEAPPEND(buf, LENGTH2(lines(i)), lines(i));
                    units := units + LENGTH2(lines(i));
                END IF;
                SYS.DBMS_LOB.WRITEAPPEND(buf, 1, CHR(10));
                units := units + 1;
                -- Bound the transfer even if the block enabled unlimited output.
                -- The client also checks the actual UTF-8 byte count.
                EXIT WHEN units >= 1048576;
            END LOOP;
        END IF;
        :buf := buf;
        :n := n;
    END;"#;

// Reserve the newline even when truncating a multibyte character at the limit.
pub(crate) fn append_line(text: &mut String, line: &str) -> bool {
    let available = MAX_BYTES.saturating_sub(text.len());
    if available == 0 {
        return true;
    }
    text.push_str(&line[..line.floor_char_boundary(available - 1)]);
    text.push('\n');
    line.len() >= available - 1
}

pub(crate) fn append(text: &mut String, lines: &str) -> bool {
    lines
        .split_terminator('\n')
        .any(|line| append_line(text, line))
}

pub(super) fn drain(conn: &Connection, op: &Operation, text: &mut String) -> Result<()> {
    drain_with(conn, op, text, BUFFERED)
}

fn drain_with(conn: &Connection, op: &Operation, text: &mut String, reader: &str) -> Result<()> {
    op.check()?;
    let mut stmt = conn.statement(reader)?.fetch_lobs().build()?;
    let limited = match stmt.execute(&[&DB_TYPE_CLOB, &0]) {
        // ORA-06550 means the reader failed to compile, e.g. without access
        // to SYS.DBMS_LOB. Never retry after GET_LINES could have consumed data.
        Err(err) if err.db_error_code() == Some(6550) => line_output(conn, op, text)?,
        Err(err) => return Err(err.into()),
        Ok(mut result) => {
            let mut row = result.out_bind_data();
            let count = row.get::<i32>(1)?;
            match row.take::<Option<Lob>>(0)? {
                Some(lob) => append(text, &read_clob(lob, op)?) || count >= MAX_LINES,
                None if count == 0 => false,
                None => return Err("O Oracle não retornou o texto do DBMS_OUTPUT.".into()),
            }
        }
    };
    if limited {
        text.push_str(LIMIT);
        conn.execute("BEGIN SYS.DBMS_OUTPUT.DISABLE; END;", &[])?;
    }
    Ok(())
}

fn read_clob(mut lob: Lob, op: &Operation) -> Result<String> {
    let units = lob.get_size()?;
    // The server appends one complete line before testing the transfer limit.
    if units > MAX_BYTES + MAX_LINE + 1 {
        return Err("O CLOB do DBMS_OUTPUT excede o limite de leitura.".into());
    }
    // Up to three UTF-8 bytes per UTF-16 unit. Allow the driver to fetch the
    // entire CLOB at once, including supplementary characters at boundaries.
    let mut buf = vec![0; units * 3];
    let mut used = 0;
    while used < buf.len() {
        op.check()?;
        let count = lob.read(&mut buf[used..]).map_err(|error| {
            match error.downcast::<oracledb::Error>() {
                Ok(driver) => Failure::Driver(driver),
                Err(error) => format!("Falha ao ler DBMS_OUTPUT. {error}").into(),
            }
        })?;
        if count == 0 {
            break;
        }
        used += count;
    }
    buf.truncate(used);
    let lines = String::from_utf8(buf).map_err(|_| "Texto inválido no DBMS_OUTPUT.")?;
    if lines.encode_utf16().count() != units {
        return Err("O Oracle retornou um DBMS_OUTPUT incompleto.".into());
    }
    Ok(lines)
}

fn line_output(conn: &Connection, op: &Operation, text: &mut String) -> Result<bool> {
    let buffer = " ".repeat(MAX_LINE);
    let mut stmt = conn.statement(GET_LINE)?.build()?;
    for _ in 0..MAX_LINES {
        op.check()?;
        let row = stmt.execute(&[&buffer, &0])?.out_bind_data();
        if row.get::<i32>(1)? != 0 {
            return Ok(false);
        }
        if append_line(text, row.get::<Option<&str>>(0)?.unwrap_or_default()) {
            break;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires disposable native Oracle in scripts/test-oracle.ps1"]
    fn output_survives_an_unavailable_lob_package() {
        use database::{Engine, Profile, TlsMode};
        use std::env;
        if env::var_os("DBEAR_TEST_OCI").is_some() {
            return;
        }
        let var = |name| env::var(name).unwrap();
        let profile = Profile {
            engine: Engine::Oracle,
            host: var("ORACLE_HOST"),
            port: var("ORACLE_PORT").parse().unwrap(),
            database: var("ORACLE_SERVICE"),
            user: "DBEAR_PUMP".into(),
            tls: TlsMode::Disable,
            ..Default::default()
        };
        assert_eq!(profile.host, "127.0.0.1");
        let config = crate::ClientConfig::new(&profile, &var("ORACLE_PASSWORD")).unwrap();
        let conn = config.login(false).unwrap();
        conn.execute("BEGIN SYS.DBMS_OUTPUT.ENABLE(1000000); SYS.DBMS_OUTPUT.PUT_LINE('ação'); SYS.DBMS_OUTPUT.NEW_LINE; END;", &[]).unwrap();
        // Exercise a real ORA-06550 without changing PUBLIC privileges.
        let reader = BUFFERED.replace("SYS.DBMS_LOB", "SYS.DBEAR_UNAVAILABLE_LOB");
        let mut text = String::new();
        let op = Operation::default();
        drain_with(&conn, &op, &mut text, &reader).unwrap();
        assert_eq!(text, "ação\n\n");
        text.clear();
        drain(&conn, &op, &mut text).unwrap();
        assert!(text.is_empty());
    }

    #[test]
    fn buffered_and_individual_lines_have_the_same_boundaries() {
        let mut output = String::new();
        assert!(!append(&mut output, ""));
        assert!(!append(&mut output, "ação 🐻\n\nabc\r\n"));
        assert_eq!(output, "ação 🐻\n\nabc\r\n");

        for available in 0..=8 {
            let mut buffered = "x".repeat(MAX_BYTES - available);
            let mut individual = buffered.clone();
            let limited = append(&mut buffered, "a🐻ç\n");
            assert!(limited);
            assert_eq!(append_line(&mut individual, "a🐻ç"), limited);
            assert_eq!(buffered, individual);
            assert!(buffered.len() <= MAX_BYTES);
            assert_eq!(buffered.ends_with('\n'), available > 0);
        }
    }
}
