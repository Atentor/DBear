//! A connection's last_warning can remain set after a later successful DDL.
//! Look up the affected object instead of reusing that stale warning.
use crate::Result;
use database::oracle_sql::{Kind, tokens};
use oracledb::Connection;

fn identifier((kind, raw): (Kind, &str)) -> Option<String> {
    match kind {
        Kind::Word => Some(raw.to_ascii_uppercase()),
        Kind::Identifier => Some(
            raw.strip_prefix('"')?
                .strip_suffix('"')?
                .replace("\"\"", "\""),
        ),
        _ => None,
    }
}

pub(crate) fn unit(sql: &str) -> Option<(Option<String>, String, String)> {
    let mut t = tokens(sql)
        .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
        .peekable();
    let first = t.next()?.1.to_ascii_uppercase();
    if !matches!(first.as_str(), "CREATE" | "ALTER") {
        return None;
    }
    let mut kind = loop {
        let name = t.next()?.1.to_ascii_uppercase();
        if !matches!(
            name.as_str(),
            "OR" | "REPLACE" | "NONEDITIONABLE" | "EDITIONABLE" | "FORCE" | "NO" | "EDITIONING"
        ) {
            break name;
        }
    };
    if !matches!(
        kind.as_str(),
        "FUNCTION" | "PROCEDURE" | "TRIGGER" | "PACKAGE" | "TYPE" | "VIEW"
    ) {
        return None;
    }
    if matches!(kind.as_str(), "PACKAGE" | "TYPE")
        && t.next_if(|(_, s)| s.eq_ignore_ascii_case("BODY")).is_some()
    {
        kind.push_str(" BODY");
    }
    if t.next_if(|(_, s)| s.eq_ignore_ascii_case("IF")).is_some() {
        t.next_if(|(_, s)| s.eq_ignore_ascii_case("NOT"));
        t.next_if(|(_, s)| s.eq_ignore_ascii_case("EXISTS"))?;
    }
    let name = identifier(t.next()?)?;
    let (owner, name) = if t.next_if(|(_, s)| *s == ".").is_some() {
        (Some(name), identifier(t.next()?)?)
    } else {
        (None, name)
    };
    if first == "ALTER"
        && matches!(kind.as_str(), "PACKAGE" | "TYPE")
        && t.any(|(_, s)| s.eq_ignore_ascii_case("BODY"))
    {
        kind.push_str(" BODY");
    }
    Some((owner, kind, name))
}

pub(super) fn check(conn: &Connection, sql: &str) -> Result<Option<String>> {
    let Some((owner, kind, name)) = unit(sql) else {
        return Ok(None);
    };
    let mut errors = Vec::new();
    let rows = conn.query(
        "SELECT line, position, text FROM sys.all_errors
        WHERE owner = NVL(:1, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
          AND type = :2 AND name = :3 AND attribute = 'ERROR'
        ORDER BY sequence FETCH FIRST 10 ROWS ONLY",
        &[&owner, &kind, &name],
    )?;
    for row in rows {
        let row = row?;
        errors.push(format!(
            "Linha {}, posição {}. {}",
            row.get::<i32>(0)?,
            row.get::<i32>(1)?,
            row.get::<String>(2)?
        ));
    }
    if errors.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "O Oracle registrou erros de compilação em {kind} {name}.\n{}",
        errors.join("\n")
    )))
}

#[test]
fn compile_targets_preserve_qualified_names() {
    assert_eq!(
        unit("/* ok */ CREATE OR REPLACE EDITIONABLE PACKAGE BODY \"Foo\".\"a.b\" AS"),
        Some((Some("Foo".into()), "PACKAGE BODY".into(), "a.b".into()))
    );
    assert_eq!(
        unit("ALTER package foo compile body"),
        Some((None, "PACKAGE BODY".into(), "FOO".into()))
    );
    assert_eq!(unit("DROP PROCEDURE f"), None);
    assert_eq!(unit("CREATE TABLE t (id number)"), None);
}
