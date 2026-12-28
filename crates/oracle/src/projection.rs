//! Infer a write target only for direct column projections of one table.
//! A successful parse is only a candidate. The grid must still validate the
//! object, column names, writable types and complete key against the dictionary.
use database::oracle_sql::{Kind, tokens};
use std::collections::HashSet;

const READ_ONLY: &str = "Para editar, consulte colunas diretas de uma única tabela.";
const AMBIGUOUS: &str = "Projeção ambígua. A grade está disponível somente para leitura.";

type Token<'a> = (Kind, &'a str);

struct Parser<'a>(&'a [Token<'a>]);

impl Parser<'_> {
    fn take(&mut self, value: &str) -> bool {
        if self
            .0
            .first()
            .is_some_and(|(_, raw)| raw.eq_ignore_ascii_case(value))
        {
            self.0 = &self.0[1..];
            true
        } else {
            false
        }
    }

    fn identifier(&mut self) -> Option<String> {
        let &(kind, raw) = self.0.first()?;
        let name = match kind {
            Kind::Identifier if raw.len() > 2 && raw.ends_with('"') => {
                raw[1..raw.len() - 1].replace("\"\"", "\"")
            }
            Kind::Word if raw.is_ascii() && raw.as_bytes()[0].is_ascii_alphabetic() => {
                let upper = raw.to_ascii_uppercase();
                if matches!(
                    upper.as_str(),
                    "ALL"
                        | "DISTINCT"
                        | "UNIQUE"
                        | "SELECT"
                        | "FROM"
                        | "AS"
                        | "WHERE"
                        | "JOIN"
                        | "CROSS"
                        | "INNER"
                        | "OUTER"
                        | "FULL"
                        | "LEFT"
                        | "RIGHT"
                        | "NATURAL"
                        | "ON"
                        | "USING"
                        | "APPLY"
                        | "GROUP"
                        | "HAVING"
                        | "UNION"
                        | "MINUS"
                        | "EXCEPT"
                        | "INTERSECT"
                        | "ORDER"
                        | "BY"
                        | "OFFSET"
                        | "FETCH"
                        | "INTO"
                        | "FOR"
                        | "WITH"
                        | "START"
                        | "CONNECT"
                        | "PIVOT"
                        | "UNPIVOT"
                        | "MATCH_RECOGNIZE"
                        | "MODEL"
                        | "QUALIFY"
                        | "VERSIONS"
                        | "PARTITION"
                        | "SUBPARTITION"
                        | "SAMPLE"
                        | "ONLY"
                        | "NULL"
                        | "TRUE"
                        | "FALSE"
                        | "SYSDATE"
                        | "SYSTIMESTAMP"
                        | "CURRENT_DATE"
                        | "CURRENT_TIMESTAMP"
                        | "CURRENT_USER"
                        | "LOCALTIMESTAMP"
                        | "DBTIMEZONE"
                        | "SESSIONTIMEZONE"
                        | "USER"
                        | "UID"
                        | "ROWID"
                        | "ROWNUM"
                        | "ORA_ROWSCN"
                        | "LEVEL"
                        | "NEXTVAL"
                        | "CURRVAL"
                        | "CONNECT_BY_ISCYCLE"
                        | "CONNECT_BY_ISLEAF"
                ) {
                    return None;
                }
                upper
            }
            _ => return None,
        };
        self.0 = &self.0[1..];
        Some(name)
    }

    fn tail(&mut self) -> Result<(), String> {
        if self.0.is_empty() {
            return Ok(());
        }
        let order = self.take("ORDER");
        if (order && !self.take("BY"))
            || !(order || self.take("WHERE") || self.take("OFFSET") || self.take("FETCH"))
        {
            return Err(READ_ONLY.into());
        }
        let mut depth = 0usize;
        for &(kind, raw) in self.0 {
            match raw {
                "(" => depth += 1,
                ")" => depth = depth.checked_sub(1).ok_or(READ_ONLY)?,
                "@" | ";" => return Err(READ_ONLY.into()),
                _ => {}
            }
            if kind == Kind::Word
                && matches!(
                    raw.to_ascii_uppercase().as_str(),
                    "SELECT"
                        | "FROM"
                        | "JOIN"
                        | "GROUP"
                        | "HAVING"
                        | "UNION"
                        | "INTERSECT"
                        | "MINUS"
                        | "EXCEPT"
                        | "FOR"
                        | "MODEL"
                        | "MATCH_RECOGNIZE"
                        | "QUALIFY"
                        | "CONNECT"
                        | "START"
                        | "PIVOT"
                        | "UNPIVOT"
                        | "VERSIONS"
                        | "AS"
                )
            {
                return Err(READ_ONLY.into());
            }
        }
        if depth != 0 {
            return Err(READ_ONLY.into());
        }
        Ok(())
    }
}

/// Columns are in result order. For an explicit list, check every result
/// heading (including aliases) before returning physical names.
pub(super) fn projection(
    sql: &str,
    columns: &[String],
) -> Result<(Option<String>, String, Vec<String>), String> {
    let mut words: Vec<_> = tokens(sql)
        .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
        .collect();
    if words.last().is_some_and(|(_, raw)| *raw == ";") {
        words.pop();
    }
    let mut p = Parser(&words);
    if !p.take("SELECT") || columns.is_empty() {
        return Err(READ_ONLY.into());
    }
    let mut physical = Vec::new();
    let mut qualifiers = Vec::new();
    loop {
        let mut field = p.identifier();
        if field.is_some() && p.take(".") {
            let prefix = field.take().unwrap();
            field = p.identifier();
            let owner = if let Some(second) = &field
                && p.take(".")
            {
                let qualifier = second.clone();
                field = p.identifier();
                (Some(prefix), qualifier)
            } else {
                (None, prefix)
            };
            qualifiers.push(owner);
        }
        let Some(field) = field else {
            if !physical.is_empty() || !p.take("*") {
                return Err(READ_ONLY.into());
            }
            physical.extend_from_slice(columns);
            break;
        };
        let explicit = p.take("AS");
        let alias = p.identifier();
        if (explicit && alias.is_none())
            || columns.get(physical.len()) != Some(alias.as_ref().unwrap_or(&field))
        {
            return Err(AMBIGUOUS.into());
        }
        physical.push(field);
        if !p.take(",") {
            break;
        }
    }
    if !p.take("FROM") {
        return Err(READ_ONLY.into());
    }
    let name = p.identifier().ok_or(READ_ONLY)?;
    let (schema, table) = if p.take(".") {
        (Some(name), p.identifier().ok_or(READ_ONLY)?)
    } else {
        (None, name)
    };
    let alias = p.identifier();
    if qualifiers.iter().any(|(owner, q)| {
        q != alias.as_ref().unwrap_or(&table)
            || (owner.is_some() && (alias.is_some() || *owner != schema))
    }) {
        return Err(AMBIGUOUS.into());
    }
    p.tail()?;
    let mut unique = HashSet::new();
    if columns.len() != physical.len()
        || physical
            .iter()
            .any(|key| key.is_empty() || !unique.insert(key))
    {
        return Err(AMBIGUOUS.into());
    }
    Ok((schema, table, physical))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_and_direct_selects_keep_real_keys() {
        let columns = vec!["PK".into(), "Título".into()];
        for sql in [
            r#"SELECT * FROM "OWNER"."TBL" ORDER BY "PK" OFFSET 0 ROWS FETCH NEXT 201 ROWS ONLY"#,
            "SELECT a.* FROM owner.tbl a WHERE id > 0 ORDER BY a.pk",
            r#"SELECT /*+ FIRST_ROWS(20) */ a.pk, a."Título" FROM owner.tbl a WHERE x IN (1,2) ORDER BY a.pk;"#,
            r#"SELECT owner.tbl.pk, "Título" FROM owner.tbl WHERE x = q'[a'; JOIN ;@]'"#,
        ] {
            assert_eq!(
                projection(sql, &columns).unwrap(),
                (Some("OWNER".into()), "TBL".into(), columns.clone())
            );
        }
        assert_eq!(
            projection(
                r#"SELECT id AS pk, x "Título" FROM "Minha Tabela""#,
                &columns
            )
            .unwrap(),
            (None, "Minha Tabela".into(), vec!["ID".into(), "X".into()])
        );
    }

    #[test]
    fn ambiguous_or_derived_rows_stay_read_only() {
        let columns = vec!["ID".into()];
        for sql in [
            "SELECT DISTINCT id FROM t",
            "SELECT UNIQUE id FROM t",
            "SELECT id FROM t JOIN u ON t.i=u.i",
            "SELECT id FROM t,u",
            "SELECT id FROM t f GROUP BY id",
            "SELECT max(id) id FROM t",
            "SELECT a.id FROM t b",
            "SELECT a.* FROM t b",
            "SELECT 1 AS id FROM t",
            "SELECT id FROM t@other",
            "SELECT id FROM t AS OF SCN 50",
            "SELECT id FROM (SELECT id FROM t)",
            "SELECT id FROM t WHERE id IN (SELECT id FROM u)",
            "SELECT id FROM t WHERE id > 0 UNION SELECT id FROM u",
            "SELECT * FROM t; DELETE FROM t;",
            "SELECT * FROM t PIVOT (sum(x) FOR y IN (1))",
            "SELECT rownum id FROM t",
            "SELECT sysdate id FROM t",
            "SELECT user AS id FROM t",
            "SELECT id AS title FROM t",
            "SELECT id, title FROM t",
            "SELECT id FROM t FOR UPDATE",
            "SELECT id FROM t WHERE id > 0 ORDER BY id MINUS SELECT id FROM u",
            "SELECT id FROM t AS OF TIMESTAMP sysdate",
        ] {
            assert!(projection(sql, &columns).is_err(), "{sql}");
        }
        assert!(projection("SELECT id, id AS id2 FROM t", &["ID".into(), "ID2".into()]).is_err());
    }
}
