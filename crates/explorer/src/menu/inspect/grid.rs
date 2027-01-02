use super::{Key, ObjectSpec, readable};
use crate::ddl::grid as pg;
use crate::menu::oracle;
use database::{Engine, ObjectKind as Kind, ResultSet};

impl ObjectSpec {
    pub fn section_has_row_ddl(&self, page: &str) -> bool {
        if !self.sections.iter().any(|(label, _)| *label == page) {
            return false;
        }
        match (self.engine(), &self.key) {
            (Engine::SqlServer, Key::Schema(_)) => {
                matches!(page, "Views" | "Funções" | "Procedures" | "Triggers")
            }
            (Engine::SqlServer, Key::Object(Kind::Table | Kind::View, _)) => page == "Triggers",
            (Engine::MySql, Key::Database | Key::Schema(_)) => {
                crate::menu::mysql::child(page, false).is_some()
            }
            (Engine::MySql, Key::Object(Kind::Table, _)) => page == "Triggers",
            (Engine::PostgreSql, Key::Database) => {
                matches!(page, "Esquemas" | "Tamanho das tabelas")
            }
            (Engine::PostgreSql, Key::Schema(_)) => matches!(
                page,
                "Objetos" | "Tabelas" | "Views" | "Índices" | "Sequências" | "Rotinas"
            ),
            (Engine::PostgreSql, Key::Object(..)) if page == "Dependências" => true,
            (Engine::PostgreSql, Key::Object(kind, _)) if readable(*kind) => matches!(
                page,
                "Colunas"
                    | "Restrições"
                    | "Chaves estrangeiras"
                    | "Índices"
                    | "Referências"
                    | "Partições"
                    | "Triggers"
                    | "Regras"
                    | "Políticas"
                    | "Permissões"
            ),
            (Engine::PostgreSql, Key::Object(Kind::DataType, _)) => {
                matches!(page, "Restrições" | "Atributos" | "Valores")
            }
            (Engine::PostgreSql, Key::Object(Kind::Index, _)) => page == "Colunas",
            (Engine::PostgreSql, Key::Column(..)) => page == "Restrições",
            (Engine::PostgreSql, Key::Item(None, group, _)) => {
                group == "Publicações" && page == "Tabelas"
            }
            (Engine::Oracle, Key::Schema(_)) => {
                page == "Objetos" || oracle_page_kind(page).is_some()
            }
            (Engine::Oracle, Key::Column(..)) => page == "Restrições",
            (Engine::Oracle, Key::Object(..)) => matches!(
                page,
                "Colunas"
                    | "Restrições"
                    | "Chaves estrangeiras"
                    | "Índices"
                    | "Referências"
                    | "Partições"
                    | "Triggers"
                    | "Permissões"
                    | "Atributos"
                    | "Dependências"
                    | "Dependentes"
                    | "Procedimentos"
                    | "Fonte"
                    | "Comentários"
            ),
            _ => false,
        }
    }

    /// Build a read-only catalog query that returns the selected definitions
    /// in grid order. A script is fetched from the inspector's live session.
    pub fn section_row_ddl(&self, page: &str, set: &ResultSet, rows: &[usize]) -> Option<String> {
        if !self.section_has_row_ddl(page) {
            return None;
        }
        let rows: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(position, &index)| Some((position, set.rows.get(index)?.as_slice())))
            .collect::<Option<_>>()?;
        if rows.is_empty() {
            return None;
        }
        match (self.engine(), &self.key) {
            (Engine::SqlServer, _) => {
                use database::mssql_sql::literal;
                let owner = literal(self.owner()?);
                let selected = rows
                    .iter()
                    .map(|&(pos, row)| {
                        let name = literal(pg::field(set, row, "Nome")?);
                        let id = pg::field(set, row, "ID")?.parse::<u32>().ok()?;
                        Some(format!("({pos},{id},{name})"))
                    })
                    .collect::<Option<Vec<_>>>()?;
                let fields = crate::menu::mssql::MODULE_FIELDS;
                Some(format!("SELECT {fields}
                    FROM (VALUES {}) AS requested(pos,id,name)
                    LEFT JOIN sys.objects o ON o.object_id=requested.id AND o.name=requested.name
                        AND o.schema_id=SCHEMA_ID({owner}) AND o.type IN ('V','FN','TF','IF','P','TR')
                    LEFT JOIN sys.sql_modules m ON m.object_id=o.object_id
                    ORDER BY requested.pos",selected.join(",")))
            }
            (Engine::MySql, _) => {
                use database::mysql_sql::quote_ident;
                let schema = quote_ident(self.owner().unwrap_or(&self.title));
                let kind = crate::menu::mysql::child(page, false)?;
                let commands = rows
                    .iter()
                    .map(|&(_, row)| {
                        let name = quote_ident(pg::field(set, row, "Nome")?);
                        Some(format!("SHOW CREATE {kind} {schema}.{name};"))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(commands.join("\n"))
            }
            (Engine::PostgreSql, Key::Database) if page == "Esquemas" => pg::schemas(&rows),
            (Engine::PostgreSql, Key::Database | Key::Item(None, _, _)) => {
                pg::tables(page, set, &rows)
            }
            (Engine::PostgreSql, Key::Schema(schema)) => {
                pg::schema_objects(schema, page, set, &rows)
            }
            (Engine::PostgreSql, Key::Object(kind, oid)) if page == "Dependências" => {
                pg::dependency_rows(self.owner()?, *kind, *oid, page, set, &rows)
            }
            (Engine::PostgreSql, Key::Object(Kind::Index, _)) => {
                self.script_query().map(str::to_owned)
            }
            (Engine::PostgreSql, Key::Object(Kind::DataType, oid)) => {
                let schema = self.owner()?;
                if page == "Restrições" {
                    pg::domain_constraints(schema, *oid, &rows)
                } else {
                    pg::type_members(schema, *oid, page, &rows)
                }
            }
            (Engine::PostgreSql, Key::Object(kind, oid)) => {
                pg::relation_rows(self.owner()?, *kind, *oid, page, set, &rows)
            }
            (Engine::PostgreSql, Key::Column(oid, _)) => {
                let (schema, kind) = self.object_group.as_ref()?;
                pg::relation_rows(schema, *kind, *oid, page, set, &rows)
            }
            (Engine::Oracle, Key::Schema(owner)) => {
                let objects = rows
                    .iter()
                    .map(|&(_, row)| {
                        Some((
                            owner.as_str(),
                            pg::field(set, row, "Nome")?,
                            oracle_page_kind(page).or_else(|| pg::field(set, row, "Tipo"))?,
                            pg::field(set, row, "ID").and_then(|id| id.parse().ok()),
                        ))
                    })
                    .collect::<Option<Vec<_>>>()?;
                oracle::oracle_objects_ddl(objects)
            }
            (Engine::Oracle, Key::Object(..)) if matches!(page, "Dependências" | "Dependentes") => {
                let objects = rows
                    .iter()
                    .map(|&(_, row)| {
                        Some((
                            pg::field(set, row, "Esquema")?,
                            pg::field(set, row, "Objeto")?,
                            pg::field(set, row, "Tipo")?,
                            None,
                        ))
                    })
                    .collect::<Option<Vec<_>>>()?;
                oracle::oracle_objects_ddl(objects)
            }
            (Engine::Oracle, Key::Object(..)) if page == "Permissões" => {
                oracle::object_grants_ddl(self.owner()?, &self.title, set, &rows)
            }
            (Engine::Oracle, Key::Object(kind, _)) => oracle::relation_grid_ddl(
                self.owner()?,
                &self.title,
                *kind,
                self.oracle_legacy(),
                page,
                &rows,
            ),
            (Engine::Oracle, Key::Column(..)) => oracle::relation_grid_ddl(
                self.owner()?,
                "",
                Kind::Table,
                self.oracle_legacy(),
                page,
                &rows,
            ),
            _ => None,
        }
    }
}

fn oracle_page_kind(page: &str) -> Option<&'static str> {
    Some(match page {
        "Tabelas" => "TABLE",
        "Views" => "VIEW",
        "Views materializadas" => "MATERIALIZED VIEW",
        "Índices" => "INDEX",
        "Sequências" => "SEQUENCE",
        "Funções" => "FUNCTION",
        "Procedures" => "PROCEDURE",
        "Packages" => "PACKAGE",
        "Corpos de packages" => "PACKAGE BODY",
        "Tipos de dados" => "TYPE",
        "Sinônimos" => "SYNONYM",
        "Triggers" => "TRIGGER",
        _ => return None,
    })
}
