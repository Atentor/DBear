//! One Oracle DDL statement per save. Oracle implicitly commits DDL, so adding
//! a second operation (e.g. a table comment) must be a separate explicit save.
use super::sql::{expression_for, view_query_for};
use database::{Catalog, Column, DbObject, ObjectKind};
use egui::{ComboBox, TextEdit, Ui};
use explorer::Design;
use sqlparser::dialect::OracleDialect;
use std::collections::HashSet;
use theme::Icon;

mod columns;
mod controls;
#[cfg(test)]
mod tests;

use columns::Field;

type Sql = Result<String, String>;

fn ident(value: &str) -> Sql {
    if value.trim().is_empty() || value.len() > 128 || value.contains(['\0', '"']) {
        return Err("Informe um nome Oracle de até 128 bytes, sem aspas duplas.".into());
    }
    Ok(format!(r#""{value}""#))
}

fn qualified(schema: &str, name: &str) -> Sql {
    Ok(format!("{}.{}", ident(schema)?, ident(name)?))
}

fn comment(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn short_identifiers(catalog: &Catalog) -> bool {
    catalog.oracle_legacy
        || (catalog.server_version_num > 0 && catalog.server_version_num < 120200)
        || catalog.oracle_compatible.is_some_and(|v| v < 120200)
}

fn legacy_identifiers(sql: &str) -> Result<(), String> {
    use database::oracle_sql::{Kind, tokens};
    // The server counts bytes, including for quoted names. String literals and
    // comments may contain arbitrary text and are never treated as identifiers.
    for (kind, text) in tokens(sql) {
        let bytes = match kind {
            Kind::Identifier => text.len().saturating_sub(2),
            Kind::Word => text.len(),
            _ => continue,
        };
        if bytes > 30 {
            return Err(format!(
                "O nome {text} excede 30 bytes. Nomes longos exigem Oracle e COMPATIBLE a partir de 12.2."
            ));
        }
    }
    Ok(())
}

fn default_expression(value: &str, catalog: &Catalog) -> Sql {
    use database::oracle_sql::{Kind, tokens};
    if catalog.oracle_legacy
        && tokens(value).any(|(kind, word)| {
            kind == Kind::Word
                && (word.eq_ignore_ascii_case("nextval") || word.eq_ignore_ascii_case("currval"))
        })
    {
        return Err(
            "No Oracle 10g/11g, use uma sequência em uma trigger para gerar o valor.".into(),
        );
    }
    expression_for(&OracleDialect {}, value)
}

fn uses_row_limiting_clause(query: &str) -> bool {
    use database::oracle_sql::{Kind, tokens};
    let mut parts = tokens(query)
        .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
        .peekable();
    while let Some((kind, word)) = parts.next() {
        if kind != Kind::Word {
            continue;
        }
        if word.eq_ignore_ascii_case("fetch")
            && let Some((Kind::Word, next)) = parts.peek()
            && (next.eq_ignore_ascii_case("first") || next.eq_ignore_ascii_case("next"))
        {
            return true;
        }
        if word.eq_ignore_ascii_case("offset")
            && matches!(
                parts.peek(),
                Some((Kind::Number | Kind::Parameter, _) | (Kind::Symbol, "(" | "+" | "-"))
            )
        {
            return true;
        }
    }
    false
}

fn objects<'a>(catalog: &'a Catalog, schema: &str) -> &'a [DbObject] {
    catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .map_or(&[], |s| &s.objects)
}

fn table<'a>(
    catalog: &'a Catalog,
    schema: &str,
    name: &str,
    allow_mv: bool,
) -> Option<&'a DbObject> {
    objects(catalog, schema).iter().find(|o| {
        o.name == name
            && (o.kind == ObjectKind::Table || allow_mv && o.kind == ObjectKind::MaterializedView)
    })
}

fn columns_sql(table: &DbObject, names: &[String]) -> Sql {
    if names.is_empty() {
        return Err("Selecione as colunas na ordem da chave.".into());
    }
    let mut seen = HashSet::new();
    names
        .iter()
        .map(|name| {
            if !table.columns.iter().any(|c| &c.name == name) || !seen.insert(name) {
                return Err("Selecione colunas válidas e distintas.".into());
            }
            ident(name)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|v| v.join(", "))
}

#[derive(PartialEq)]
pub(super) struct OracleForm {
    fields: Vec<Field>,
    selected: Vec<String>,
    other_schema: String,
    other_table: String,
    other_columns: Vec<String>,
    mode: &'static str,
    source: String,
    note: String,
    new_name: String,
    unique: bool,
    replace: bool,
    start: i64,
    increment: i64,
    cache: u32,
    cycle: bool,
    trigger_time: &'static str,
    trigger_events: [bool; 3],
    each_row: bool,
}

impl OracleForm {
    pub(super) fn target_scope(&self, catalog: &Catalog) -> Option<database::CatalogScope> {
        let obj = table(catalog, &self.other_schema, &self.other_table, false)?;
        Some(database::CatalogScope::Object(
            self.other_schema.clone(),
            obj.kind,
            obj.oid,
            obj.name.clone(),
        ))
    }

    pub(super) fn new(spec: &Design) -> Self {
        let column = spec.column.as_ref();
        let mode = match spec.kind {
            "CONSTRAINT" => "UNIQUE",
            "FOREIGN KEY" => "NO ACTION",
            "EDIT TABLE" | "EDIT COLUMN" => "Comentário",
            _ => "",
        };
        let source = match spec.kind {
            "PROCEDURE" => "IS\nBEGIN\n  NULL;\nEND;",
            "FUNCTION" => "RETURN NUMBER IS\nBEGIN\n  RETURN 1;\nEND;",
            "PACKAGE" => "AS\n  PROCEDURE executar;\nEND;",
            "PACKAGE BODY" => "AS\n  PROCEDURE executar IS\n  BEGIN\n    NULL;\n  END;\nEND;",
            "TYPE" => "AS OBJECT (\n  ID NUMBER,\n  NOME VARCHAR2(100 CHAR)\n);",
            "TRIGGER" => "BEGIN\n  NULL;\nEND;",
            "EDIT COLUMN" => column
                .and_then(|c| c.details.default_sql.as_deref())
                .unwrap_or_default(),
            _ => "",
        };
        Self {
            fields: vec![if spec.kind == "EDIT COLUMN" {
                column.map(Field::from_column).unwrap_or_default()
            } else {
                Field::default()
            }],
            selected: column.map(|c| vec![c.name.clone()]).unwrap_or_default(),
            other_schema: spec.schema.clone().unwrap_or_default(),
            other_table: String::new(),
            other_columns: vec![],
            mode,
            source: source.into(),
            new_name: column
                .map(|c| c.name.clone())
                .or_else(|| spec.relation.clone())
                .unwrap_or_default(),
            note: column
                .map(|c| c.details.comment.clone())
                .or_else(|| spec.options.as_ref().map(|o| o.comment.clone()))
                .unwrap_or_default(),
            unique: false,
            replace: false,
            start: 1,
            increment: 1,
            cache: 20,
            cycle: false,
            trigger_time: "BEFORE",
            trigger_events: [true, false, false],
            each_row: true,
        }
    }

    pub(super) fn reset_selection(&mut self) {
        self.selected.clear();
    }

    pub(super) fn rename_to(&self) -> Option<&str> {
        (self.mode == "Nome").then_some(self.new_name.as_str())
    }

    pub(super) fn sql(
        &self,
        spec: &Design,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Sql {
        if !catalog.schemas.iter().any(|s| s.name == schema) {
            return Err("Escolha um esquema Oracle disponível.".into());
        }
        let q = qualified(schema, name)?;
        let kind = spec.kind;
        let sql = if spec.parent.is_some() || matches!(kind, "INDEX" | "TRIGGER") {
            let parent = table(catalog, schema, relation, kind == "INDEX")
                .filter(|p| spec.parent.is_none_or(|oid| oid == p.oid))
                .ok_or("Escolha uma tabela disponível na conexão.")?;
            let table = qualified(schema, relation)?;
            self.child_sql(spec, catalog, parent, &table, &q, name)?
        } else {
            let create = if self.replace {
                "CREATE OR REPLACE"
            } else {
                "CREATE"
            };
            match kind {
                "TABLE" => self.table_sql(&q, catalog)?,
                "SEQUENCE" => {
                    if self.increment == 0 || self.cache == 1 {
                        return Err(
                            "Use um incremento diferente de zero e cache de 0 ou pelo menos 2."
                                .into(),
                        );
                    }
                    let cache = if self.cache == 0 {
                        "NOCACHE".into()
                    } else {
                        format!("CACHE {}", self.cache)
                    };
                    let cycle = if self.cycle { "CYCLE" } else { "NOCYCLE" };
                    let bounds = if self.increment > 0 {
                        format!(
                            "MINVALUE {} MAXVALUE 9999999999999999999999999999",
                            self.start.min(1)
                        )
                    } else {
                        format!(
                            "MINVALUE -999999999999999999999999999 MAXVALUE {}",
                            self.start.max(-1)
                        )
                    };
                    format!(
                        "CREATE SEQUENCE {q}\nSTART WITH {} INCREMENT BY {}\n{bounds} {cache} {cycle}",
                        self.start, self.increment
                    )
                }
                "VIEW" | "MATERIALIZED VIEW" => {
                    let query = view_query_for(&OracleDialect {}, &self.source)?;
                    if catalog.oracle_legacy && uses_row_limiting_clause(&query) {
                        return Err(
                            "No Oracle 10g/11g, limite os registros da view usando ROWNUM.".into(),
                        );
                    }
                    let create = if kind == "VIEW" { create } else { "CREATE" };
                    format!("{create} {kind} {q} AS\n{query}")
                }
                "SYNONYM" => {
                    let target = qualified(&self.other_schema, &self.other_table)?;
                    if !objects(catalog, &self.other_schema)
                        .iter()
                        .any(|o| o.name == self.other_table && synonym_target(o))
                    {
                        return Err("Selecione o objeto de destino.".into());
                    }
                    if target == q {
                        return Err("O sinônimo deve apontar para outro objeto.".into());
                    }
                    format!("{create} SYNONYM {q} FOR {target}")
                }
                "FUNCTION" | "PROCEDURE" | "PACKAGE" | "PACKAGE BODY" | "TYPE" => {
                    let body = self.body()?;
                    format!("{create} {kind} {q}\n{body}")
                }
                _ => return Err("Operação indisponível neste serviço Oracle.".into()),
            }
        };
        if short_identifiers(catalog) {
            legacy_identifiers(&sql)?;
        }
        if sql.contains('\0') || database::oracle_statements(&sql).as_slice() != [sql.trim()] {
            return Err(
                "Use uma única instrução Oracle, sem barra de execução ou comandos adicionais."
                    .into(),
            );
        }
        Ok(sql)
    }

    fn body(&self) -> Result<&str, String> {
        let body = self.source.trim();
        if !body.ends_with(';') || body.len() < 2 {
            return Err("Complete a definição e finalize com ponto e vírgula.".into());
        }
        Ok(body)
    }

    fn child_sql(
        &self,
        spec: &Design,
        catalog: &Catalog,
        parent: &DbObject,
        table_sql: &str,
        q: &str,
        name: &str,
    ) -> Sql {
        let id = ident(name)?;
        let alter = format!("ALTER TABLE {table_sql}");
        match spec.kind {
            "COLUMN" => {
                if parent.columns.iter().any(|c| c.name == name) {
                    return Err("Esta coluna já existe na tabela.".into());
                }
                let field = &self.fields[0];
                if field.pk && parent.columns.iter().any(|c| c.primary_key) {
                    return Err(super::EXISTING_PK.into());
                }
                let pk = if field.pk { " PRIMARY KEY" } else { "" };
                Ok(format!(
                    "{alter} ADD ({id} {}{pk})",
                    field.definition(catalog)?
                ))
            }
            "EDIT COLUMN" => {
                let original = spec
                    .column
                    .as_ref()
                    .filter(|orig| {
                        parent.columns.iter().any(|c| {
                            c.name == orig.name
                                && c.details == orig.details
                                && c.data_type == orig.data_type
                                && c.nullable == orig.nullable
                                && c.primary_key == orig.primary_key
                        })
                    })
                    .ok_or("A coluna mudou. Atualize o catálogo e reabra a edição.")?;
                if let Some(new_name) = self.rename_to() {
                    if parent.columns.iter().any(|column| column.name == new_name) {
                        return Err("Escolha um novo nome de coluna disponível.".into());
                    }
                    return Ok(format!(
                        "{alter} RENAME COLUMN {id} TO {}",
                        ident(new_name)?
                    ));
                }
                self.edit_column(original, catalog, table_sql, &id)
            }
            "EDIT TABLE" => {
                if spec.options != parent.table_options {
                    return Err("A tabela mudou. Reabra a edição.".into());
                }
                match self.mode {
                    "Nome" => {
                        if self.new_name == parent.name {
                            return Err("Altere o nome da tabela.".into());
                        }
                        Ok(format!("{alter} RENAME TO {}", ident(&self.new_name)?))
                    }
                    "Comentário" => {
                        if spec
                            .options
                            .as_ref()
                            .is_some_and(|o| o.comment == self.note)
                        {
                            return Err("Altere o comentário da tabela.".into());
                        }
                        Ok(format!(
                            "COMMENT ON TABLE {table_sql} IS {}",
                            comment(&self.note)
                        ))
                    }
                    "Tablespace" if !catalog.oracle_legacy => {
                        if !catalog
                            .sections
                            .get("Espaços de tabelas")
                            .is_some_and(|ts| ts.contains(&self.other_table))
                        {
                            return Err("Escolha um tablespace.".into());
                        }
                        Ok(format!(
                            "{alter} MOVE TABLESPACE {} UPDATE INDEXES",
                            ident(&self.other_table)?
                        ))
                    }
                    "Somente leitura"
                        if !catalog.oracle_legacy || catalog.server_version_num >= 110000 =>
                    {
                        Ok(format!("{alter} READ ONLY"))
                    }
                    "Leitura e escrita"
                        if !catalog.oracle_legacy || catalog.server_version_num >= 110000 =>
                    {
                        Ok(format!("{alter} READ WRITE"))
                    }
                    _ => Err("Escolha uma operação.".into()),
                }
            }
            "INDEX" => {
                let cols = columns_sql(parent, &self.selected)?;
                let unique = if self.unique { "UNIQUE " } else { "" };
                Ok(format!("CREATE {unique}INDEX {q} ON {table_sql} ({cols})"))
            }
            "CONSTRAINT" => {
                let clause = match self.mode {
                    "PRIMARY KEY" | "UNIQUE" => {
                        if self.mode == "PRIMARY KEY"
                            && parent.columns.iter().any(|c| c.primary_key)
                        {
                            return Err(super::EXISTING_PK.into());
                        }
                        format!("{} ({})", self.mode, columns_sql(parent, &self.selected)?)
                    }
                    "CHECK" => format!(
                        "CHECK ({})",
                        expression_for(&OracleDialect {}, &self.source)?
                    ),
                    _ => return Err("Escolha uma restrição.".into()),
                };
                Ok(format!("{alter} ADD CONSTRAINT {id} {clause}"))
            }
            "FOREIGN KEY" => {
                let other = table(catalog, &self.other_schema, &self.other_table, false)
                    .ok_or("Escolha uma tabela de destino.")?;
                let target = qualified(&self.other_schema, &self.other_table)?;
                let source_cols = columns_sql(parent, &self.selected)?;
                let dest_cols = columns_sql(other, &self.other_columns)?;
                if self.selected.len() != self.other_columns.len() {
                    return Err("Use a mesma quantidade de colunas na origem e no destino.".into());
                }
                let on_delete = match self.mode {
                    "CASCADE" => " ON DELETE CASCADE",
                    "SET NULL" => " ON DELETE SET NULL",
                    _ => "",
                };
                Ok(format!(
                    "{alter} ADD CONSTRAINT {id}\nFOREIGN KEY ({source_cols}) REFERENCES {target} ({dest_cols}){on_delete}"
                ))
            }
            "TRIGGER" => {
                let events = ["INSERT", "UPDATE", "DELETE"]
                    .into_iter()
                    .zip(self.trigger_events)
                    .filter_map(|(s, on)| on.then_some(s))
                    .collect::<Vec<_>>()
                    .join(" OR ");
                if events.is_empty() {
                    return Err("Escolha ao menos um evento da trigger.".into());
                }
                let row = if self.each_row { "\nFOR EACH ROW" } else { "" };
                let create = if self.replace {
                    "CREATE OR REPLACE"
                } else {
                    "CREATE"
                };
                Ok(format!(
                    "{create} TRIGGER {q}\n{} {events} ON {table_sql}{row}\n{}",
                    self.trigger_time,
                    self.body()?
                ))
            }
            _ => Err("Este objeto não admite alterações por este formulário.".into()),
        }
    }
}

fn synonym_target(obj: &DbObject) -> bool {
    matches!(
        obj.kind,
        ObjectKind::Table
            | ObjectKind::View
            | ObjectKind::MaterializedView
            | ObjectKind::Procedure
            | ObjectKind::Function
            | ObjectKind::Sequence
            | ObjectKind::Package
            | ObjectKind::DataType
    )
}
