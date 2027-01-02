//! Explicit FK completions share SQL alias and scope parsing with Ctrl+Space.
//! The GUI obtains complete constraints separately, never during typing.
use super::{Context, next_alias};
use crate::{
    SqlEditor,
    relations::name,
    sql::{Kind, tokens},
};
use database::Engine;

pub struct JoinSource {
    pub schema: String,
    pub table: String,
    pub qualifier: String,
}

pub struct JoinSite {
    engine: Engine,
    pub sources: Vec<JoinSource>,
    alias: String,
    at: usize,
    prefix: &'static str,
    space_after: bool,
}

const USAGE: &str =
    "Posicione o cursor após a tabela, o apelido ou a palavra JOIN. Use uma tabela física no FROM.";

impl SqlEditor {
    pub fn join_site(&self, default_schema: &str) -> Result<JoinSite, String> {
        if self.text.len() > 4 * 1024 * 1024 || !self.selection.is_empty() {
            return Err("Retire a seleção e use um script de até 4 MiB para sugerir JOINs.".into());
        }
        JoinSite::parse(self.engine, &self.text, self.cursor_byte(), default_schema)
    }
}

impl JoinSite {
    fn parse(
        engine: Engine,
        text: &str,
        cursor: usize,
        default_schema: &str,
    ) -> Result<Self, String> {
        let text = if engine == Engine::SqlServer {
            let batch = database::mssql_sql::command_range(text, cursor);
            if batch.is_empty() {
                return Err(USAGE.into());
            }
            // Preserve original character offsets. Neither a trailing GO
            // nor aliases in subsequent batches belong to this insertion.
            &text[..batch.end]
        } else {
            text
        };
        let before = text[..cursor].trim_end();
        let before = before.strip_suffix(';').unwrap_or(before).trim_end();
        let pos = before.len();
        // Insert a synthetic space so the alias immediately before the cursor
        // remains a source, not a partially typed completion prefix.
        let probe = format!("{before} ");
        let ctx = Context::parse(engine, &probe, probe.len()).ok_or(USAGE)?;
        if ctx.sources.len() > 128 {
            return Err("Use uma consulta com até 128 fontes para sugerir JOINs.".into());
        }
        let typed_join = ctx.previous.eq_ignore_ascii_case("join");
        if typed_join {
            let (previous, _) = tokens(engine, before)
                .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
                .fold((None, None), |(_, last), (_, word)| (last, Some(word)));
            if previous.is_some_and(|p| {
                p.eq_ignore_ascii_case("CROSS") || p.eq_ignore_ascii_case("NATURAL")
            }) {
                return Err("Use JOIN, LEFT JOIN, RIGHT JOIN, FULL JOIN ou INNER JOIN para incluir a condição ON.".into());
            }
        } else if !ctx
            .sources
            .iter()
            .any(|s| s.qualifier() == name(engine, ctx.previous))
        {
            return Err(USAGE.into());
        }
        if let Some((_, next)) =
            tokens(engine, &text[pos..]).find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))
            && !matches!(
                next.to_ascii_uppercase().as_str(),
                ";" | ")"
                    | "WHERE"
                    | "GROUP"
                    | "ORDER"
                    | "LIMIT"
                    | "OFFSET"
                    | "FETCH"
                    | "HAVING"
                    | "UNION"
                    | "INTERSECT"
                    | "EXCEPT"
                    | "MINUS"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "FULL"
                    | "INNER"
                    | "CROSS"
                    | "CONNECT"
                    | "START"
                    | "FOR"
            )
        {
            return Err(USAGE.into());
        }
        let sources = ctx
            .sources
            .iter()
            .filter(|s| s.name != "(" && !ctx.is_cte(engine, s.schema.as_deref(), &s.name))
            .filter(|s| {
                ctx.sources
                    .iter()
                    .filter(|p| crate::relations::matches(engine, p.qualifier(), s.qualifier()))
                    .count()
                    == 1
            })
            .map(|s| JoinSource {
                schema: s.schema.as_deref().unwrap_or(default_schema).into(),
                table: s.name.clone(),
                qualifier: s.qualifier().into(),
            })
            .filter(|s| !s.schema.is_empty())
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return Err(USAGE.into());
        }
        // A JOIN inserted before another authored JOIN cannot reuse an
        // alias from the suffix, nor reference that not-yet-visible source.
        let all = format!("{probe}{}", &text[pos..]);
        let full = Context::parse(engine, &all, probe.len()).ok_or(USAGE)?;
        if full.sources.len() > 128 {
            return Err("Use uma consulta com até 128 fontes para sugerir JOINs.".into());
        }
        Ok(Self {
            engine,
            sources,
            alias: next_alias(engine, &full.sources),
            at: text[..pos].chars().count(),
            prefix: if typed_join { " " } else { "\nJOIN " },
            space_after: text[pos..].starts_with(|c: char| c.is_alphabetic()),
        })
    }

    /// Column pairs are in constraint order, from the existing source to
    /// the newly appended table, irrespective of which end owns the FK.
    pub fn suggestion(
        &self,
        index: usize,
        schema: &str,
        table: &str,
        pairs: &[(String, String)],
    ) -> Option<String> {
        let source = self.sources.get(index)?;
        if schema.is_empty()
            || table.is_empty()
            || pairs.is_empty()
            || pairs.iter().any(|(a, b)| a.is_empty() || b.is_empty())
        {
            return None;
        }
        let quoted = |raw: &str| match self.engine {
            Engine::MySql => database::mysql_sql::quote_ident(raw),
            Engine::SqlServer => database::mssql_sql::quote_ident(raw),
            _ => format!("\"{}\"", raw.replace('"', "\"\"")),
        };
        let mut sql = format!(
            "{}{}.{} {} ON ",
            self.prefix,
            quoted(schema),
            quoted(table),
            self.alias
        );
        for (i, (a, b)) in pairs.iter().enumerate() {
            if i > 0 {
                sql.push_str(" AND ");
            }
            sql.push_str(&format!(
                "{}.{} = {}.{}",
                quoted(&source.qualifier),
                quoted(a),
                self.alias,
                quoted(b)
            ));
        }
        if self.space_after {
            sql.push(' ');
        }
        Some(sql)
    }

    pub fn insert(&self, editor: &mut SqlEditor, sql: &str) {
        editor.restore_selection([self.at, self.at]);
        editor.insert_snippet(sql);
    }

    pub fn matches_source(&self, index: usize, schema: &str, table: &str) -> bool {
        self.sources.get(index).is_some_and(|s| {
            crate::relations::matches(self.engine, schema, &s.schema)
                && crate::relations::matches(self.engine, table, &s.table)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mssql_join_stays_inside_the_current_batch_and_excludes_other_catalogs() {
        let db = Engine::SqlServer;
        let prefix = "SELECT N'🐻'\nGO\nSELECT * FROM [dbo].[items] a";
        let sql = format!("{prefix}\nGO 2\nSELECT * FROM [dbo].[other] b");
        let site = JoinSite::parse(db, &sql, prefix.len(), "dbo").unwrap();
        assert_eq!(site.at, prefix.chars().count());
        assert_eq!(site.sources.len(), 1);
        assert_eq!(site.sources[0].table, "items");
        assert_eq!(site.alias, "b");
        for sql in [
            "WITH items AS (SELECT 1 AS id) SELECT * FROM ITEMS a JOIN ",
            "SELECT * FROM [db].[dbo].[items] a JOIN ",
            "SELECT * FROM [server].[db].[dbo].[items] a JOIN ",
            "SELECT * FROM dbo.items a\nGO ",
        ] {
            assert!(JoinSite::parse(db, sql, sql.len(), "dbo").is_err(), "{sql}");
        }
    }

    #[test]
    fn mysql_join_quotes_keys_and_preserves_mixed_case_names() {
        let sql = "SELECT * FROM `Order` AS a";
        let site = JoinSite::parse(Engine::MySql, sql, sql.len(), "MyDb").unwrap();
        assert_eq!(site.sources[0].table, "Order");
        assert_eq!(
            site.suggestion(0, "MyDb", "t`x", &[("Key".into(), "id".into())])
                .unwrap(),
            "\nJOIN `MyDb`.`t``x` b ON `a`.`Key` = b.`id`"
        );
    }
    #[test]
    fn joins_quoted_columns_without_replacing_the_alias_or_statement_delimiter() {
        let sql = r#"select 'ação' from "Loja"."Nota" a;"#;
        let mut editor = SqlEditor::new(sql.to_owned());
        editor.restore_selection([sql.chars().count(); 2]);
        let site = editor.join_site("public").unwrap();
        assert_eq!(site.sources[0].schema, "Loja");
        let suffix = site
            .suggestion(
                0,
                "public",
                "from",
                &[
                    ("tenant".into(), "org".into()),
                    ("Fk\"x".into(), "chave".into()),
                ],
            )
            .unwrap();
        site.insert(&mut editor, &suffix);
        assert_eq!(
            editor.text,
            "select 'ação' from \"Loja\".\"Nota\" a\nJOIN \"public\".\"from\" b ON \"a\".\"tenant\" = b.\"org\" AND \"a\".\"Fk\"\"x\" = b.\"chave\";"
        );
    }
    #[test]
    fn ignores_comments_and_reserves_aliases_after_the_caret() {
        let sql = "select * from product a join other b on a.id=b.id";
        let site = JoinSite::parse(
            Engine::PostgreSql,
            sql,
            sql.find(" join").unwrap(),
            "public",
        )
        .unwrap();
        assert_eq!(site.sources.len(), 1);
        assert_eq!(site.alias, "c");
        let sql = "select * from t a cross /* x */ join /*ação*/";
        assert!(JoinSite::parse(Engine::PostgreSql, sql, sql.len(), "public").is_err());
    }

    #[test]
    fn preserves_join_type_and_respects_oracle_folding_and_shadowed_ctes() {
        let sql = "select * from pedidos p left join ";
        let site = JoinSite::parse(Engine::Oracle, sql, sql.len(), "LOJA").unwrap();
        assert_eq!(site.sources[0].qualifier, "P");
        assert_eq!(site.sources[0].table, "PEDIDOS");
        assert_eq!(
            site.suggestion(0, "RH", "Cliente", &[("ID".into(), "A".into())])
                .unwrap(),
            " \"RH\".\"Cliente\" a ON \"P\".\"ID\" = a.\"A\""
        );
        for sql in [
            "WITH t AS (SELECT * FROM other) SELECT * FROM t a",
            "SELECT * FROM t WHERE a=1",
            "SELECT * FROM t t CROSS JOIN",
            "select 'from t'",
        ] {
            assert!(
                JoinSite::parse(Engine::PostgreSql, sql, sql.len(), "public").is_err(),
                "{sql}"
            );
        }
    }
}
