//! MySQL has no public relation OID. The UI uses the same CRC32 over the
//! exact (database, table) pair as the diagram SQL. It is a navigation key,
//! never authority to modify an object. Verify identifiers on the server.
use crate::error;
use database::{
    Catalog, CatalogScope as Scope, Column, ColumnDetails, DbObject, Engine, FieldType,
    ObjectKind as Kind, Schema, Sections, TableOptions, mysql_sql::quote_ident,
};
use mysql::{Conn, prelude::Queryable};
use std::collections::{HashMap, HashSet};

pub(crate) fn oid(schema: &str, name: &str) -> u32 {
    let mut hash = crc32fast::Hasher::new();
    hash.update(schema.as_bytes());
    hash.update(&[0]);
    hash.update(name.as_bytes());
    hash.finalize()
}

pub(crate) fn databases(conn: &mut Conn) -> Result<Vec<String>, String> {
    conn.query("SHOW DATABASES").map_err(error)
}

/// Short-lived optimistic version carried by ApplyTableDdl on MySQL.
/// Always verify the physical database, table and column names separately.
pub fn column_fingerprint(col: &Column) -> i32 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let details = &col.details;
    let mut hash = DefaultHasher::new();
    (
        &col.name,
        &col.data_type,
        col.nullable,
        col.primary_key,
        details.attnum,
        &details.type_name,
        &details.type_schema,
        &details.identity,
        &details.generated,
        &details.default_sql,
        &details.comment,
    )
        .hash(&mut hash);
    hash.finish() as i32
}

pub(crate) fn verify_table(
    conn: &mut Conn,
    schema: &str,
    table: &str,
    expected: u32,
    column: Option<(String, i32)>,
) -> Result<(), String> {
    let exists: Option<u8> = conn.exec_first(
        "SELECT 1 FROM information_schema.tables WHERE table_schema=? AND table_name=? AND table_type='BASE TABLE'",
        (schema, table),
    ).map_err(error)?;
    if exists.is_none() || oid(schema, table) != expected {
        return Err("A tabela mudou ou não está disponível. Atualize o catálogo.".into());
    }
    crate::grid::persistent_table(conn, schema, table)?;
    if let Some((name, fingerprint)) = column {
        let columns = read_columns(conn, schema, Some(table), Some(&name))?;
        if !columns.iter().any(|(source, col)| {
            source == table && col.name == name && column_fingerprint(col) == fingerprint
        }) {
            return Err("A coluna mudou. Reabra a edição pelo Explorador.".into());
        }
    }
    Ok(())
}

pub(crate) fn load(conn: &mut Conn, schema: &str, scope: &Scope) -> Result<Catalog, String> {
    let (major, minor, patch) = conn.server_version();
    let mut catalog = Catalog {
        engine: Engine::MySql,
        default_schema: schema.into(),
        server_version_num: u32::from(major) * 10000 + u32::from(minor) * 100 + u32::from(patch),
        partial: (*scope != Scope::Full).then(|| HashSet::from([scope.clone()])),
        ..Default::default()
    };
    if matches!(scope, Scope::Roots | Scope::Full) {
        catalog.field_types = [
            "tinyint",
            "smallint",
            "mediumint",
            "int",
            "bigint",
            "decimal",
            "float",
            "double",
            "bit",
            "boolean",
            "date",
            "datetime",
            "timestamp",
            "time",
            "year",
            "char",
            "varchar",
            "binary",
            "varbinary",
            "tinytext",
            "text",
            "mediumtext",
            "longtext",
            "tinyblob",
            "blob",
            "mediumblob",
            "longblob",
            "enum",
            "set",
            "json",
            "geometry",
            "point",
            "linestring",
            "polygon",
            "multipoint",
            "multilinestring",
            "multipolygon",
            "geometrycollection",
        ]
        .into_iter()
        .map(|name| FieldType {
            name: name.into(),
            ..Default::default()
        })
        .collect();
    }
    if matches!(scope, Scope::Sections | Scope::Full) {
        catalog.sections = sections(conn);
    }
    if schema.is_empty() || matches!(scope, Scope::Sections | Scope::Sizes(_)) {
        return Ok(catalog);
    }
    let mut objects = Vec::new();
    match scope {
        Scope::Roots => {}
        Scope::Search(needle, owners) => {
            if owners.iter().any(|owner| owner == schema) {
                let mut hits = HashSet::new();
                for (source, field, owner, parent) in [
                    ("columns", "column_name", "table_schema", "table_name"),
                    (
                        "table_constraints",
                        "constraint_name",
                        "table_schema",
                        "table_name",
                    ),
                    ("statistics", "index_name", "table_schema", "table_name"),
                    (
                        "triggers",
                        "trigger_name",
                        "trigger_schema",
                        "event_object_table",
                    ),
                    (
                        "key_column_usage",
                        "constraint_name",
                        "referenced_table_schema",
                        "referenced_table_name",
                    ),
                ] {
                    let rows: Vec<String> = conn.exec(format!(
                        "SELECT DISTINCT {parent} FROM information_schema.{source} WHERE {owner}=? AND INSTR(LOWER({field}), LOWER(?))>0"
                    ), (schema, needle)).map_err(error)?;
                    hits.extend(rows);
                }
                catalog.search_parents = Some(Box::new(HashMap::from([(schema.to_owned(), hits)])));
            }
            return Ok(catalog);
        }
        _ => {
            let kind = match scope {
                Scope::Group(_, kind) | Scope::Object(_, kind, ..) => Some(*kind),
                _ => None,
            };
            let name = match scope {
                Scope::Object(_, _, _, name) | Scope::Lookup { name, .. } => Some(name.as_str()),
                _ => None,
            };
            objects = names(conn, schema, kind, name)?;
            if let Scope::Object(_, _, id, exact) = scope {
                objects.retain(|o| o.oid == *id && o.name == *exact);
            }
            if matches!(scope, Scope::Full | Scope::Object(..)) {
                details(conn, schema, name, &mut objects)?;
            }
        }
    }
    catalog.schemas.push(Schema {
        name: schema.into(),
        objects,
    });
    Ok(catalog)
}

fn sections(conn: &mut Conn) -> Sections {
    let mut result = Sections::new();
    for (section, rows) in [
        (
            "Servidor",
            &[
                "Versão",
                "Variáveis",
                "Status",
                "Engines",
                "Plugins",
                "Charsets",
                "Collations",
                "InnoDB",
            ][..],
        ),
        ("Banco", &["Privilégios", "Tamanhos", "Partições"][..]),
        (
            "Bloqueios",
            &["Locks de dados", "Espera", "Locks de metadados"][..],
        ),
    ] {
        result.insert(section.into(), rows.iter().map(|s| s.to_string()).collect());
    }
    // Do not require SELECT on mysql.user or PROCESS for basic browsing.
    for (section, query) in [
        (
            "Sessões",
            "SELECT CONCAT(id,' · ',user,' · ',command) FROM information_schema.processlist ORDER BY id",
        ),
        (
            "Usuários",
            "SELECT CONCAT(QUOTE(user),'@',QUOTE(host)) FROM mysql.user ORDER BY user,host",
        ),
        (
            "Espaços de tabelas",
            "SELECT DISTINCT tablespace_name FROM information_schema.files WHERE tablespace_name IS NOT NULL ORDER BY 1",
        ),
    ] {
        if let Ok(items) = conn.query(query) {
            result.insert(section.into(), items);
        }
    }
    result
}

fn object(schema: &str, name: String, kind: Kind) -> DbObject {
    DbObject {
        oid: oid(schema, &name),
        name,
        kind,
        routine_name: None,
        routine_args: None,
        return_type: None,
        is_domain: false,
        ordered_set: false,
        columns: vec![],
        table_options: None,
        size: None,
        sections: Sections::new(),
    }
}

fn names(
    conn: &mut Conn,
    schema: &str,
    kind: Option<Kind>,
    exact: Option<&str>,
) -> Result<Vec<DbObject>, String> {
    let mut objects = Vec::new();
    let wanted = |k| kind.is_none_or(|x| x == k);
    if wanted(Kind::Table) || wanted(Kind::View) {
        let rows = conn
            .exec_map(
                "SELECT table_name, table_type, table_comment, data_length + index_length
             FROM information_schema.tables WHERE table_schema=? AND (? IS NULL OR table_name=?)",
                (schema, exact, exact),
                |(name, table_type, comment, bytes): (
                    String,
                    String,
                    Option<String>,
                    Option<u64>,
                )| {
                    let kind = if table_type.contains("VIEW") {
                        Kind::View
                    } else {
                        Kind::Table
                    };
                    let mut obj = object(schema, name, kind);
                    if kind == Kind::Table {
                        obj.table_options = Some(TableOptions {
                            owner: String::new(),
                            comment: comment.unwrap_or_default(),
                            tablespace: String::new(),
                            row_security: false,
                            force_security: false,
                        });
                        obj.size = bytes.map(|n| {
                            if n >= 1 << 30 {
                                format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64)
                            } else if n >= 1 << 20 {
                                format!("{:.1} MiB", n as f64 / (1u64 << 20) as f64)
                            } else {
                                format!("{} KiB", n / 1024)
                            }
                        });
                    }
                    obj
                },
            )
            .map_err(error)?;
        objects.extend(rows.into_iter().filter(|o| wanted(o.kind)));
    }
    if wanted(Kind::Procedure) || wanted(Kind::Function) {
        let params = (schema, exact, exact);
        let routines: Vec<(String, String, Option<String>)> = conn
            .exec(
                "SELECT routine_name, routine_type, dtd_identifier FROM information_schema.routines
             WHERE routine_schema=? AND (? IS NULL OR routine_name=?)",
                params,
            )
            .map_err(error)?;
        let mut by_name = HashMap::new();
        for (name, category, ty) in routines {
            let k = if category == "FUNCTION" {
                Kind::Function
            } else {
                Kind::Procedure
            };
            if wanted(k) {
                let mut obj = object(schema, name.clone(), k);
                obj.routine_name = Some(name.clone());
                obj.return_type = ty.filter(|v| !v.is_empty());
                by_name.insert((category, name), objects.len());
                objects.push(obj);
            }
        }
        if !by_name.is_empty() {
            let arguments: Vec<(String,String,String,String)>=conn.exec(
                "SELECT routine_type, specific_name, parameter_mode, parameter_name
                 FROM information_schema.parameters
                 WHERE specific_schema=? AND (? IS NULL OR specific_name=?)
                   AND ordinal_position>0 AND parameter_name IS NOT NULL AND parameter_mode IS NOT NULL
                 ORDER BY specific_name, routine_type, ordinal_position",
                params,
            ).map_err(error)?;
            for (category, name, mode, param) in arguments {
                if let Some(&i) = by_name.get(&(category, name)) {
                    objects[i]
                        .sections
                        .entry("Parâmetros".into())
                        .or_default()
                        .push(format!("{mode} {param}"));
                }
            }
        }
    }
    for (kind, field, source) in [
        (Kind::Trigger, "trigger", "triggers"),
        (Kind::Event, "event", "events"),
    ] {
        if wanted(kind) {
            let rows:Vec<(String,String)>=conn.exec(format!(
                "SELECT {field}_name, definer FROM information_schema.{source} WHERE {field}_schema=? AND (? IS NULL OR {field}_name=?)"
            ), (schema, exact, exact)).map_err(error)?;
            for (name, definer) in rows {
                let mut obj = object(schema, name, kind);
                obj.sections.insert("Definer".into(), vec![definer]);
                objects.push(obj);
            }
        }
    }
    objects.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    let mut ids = HashSet::new();
    if objects.iter().any(|obj| !ids.insert((obj.kind, obj.oid))) {
        return Err(
            "Duas identidades do catálogo coincidem. Abra os objetos pelo nome no editor SQL."
                .into(),
        );
    }
    Ok(objects)
}

fn read_columns(
    conn: &mut Conn,
    schema: &str,
    exact: Option<&str>,
    column: Option<&str>,
) -> Result<Vec<(String, Column)>, String> {
    let args = (schema, exact, exact, column, column);
    type RawColumn = (
        String,
        String,
        i32,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    );
    let columns: Vec<RawColumn> = conn.exec(
        "SELECT table_name, column_name, ordinal_position, column_type, data_type, is_nullable,
                column_key, extra, column_default, generation_expression, column_comment, collation_name
         FROM information_schema.columns WHERE table_schema=? AND (? IS NULL OR table_name=?)
           AND (? IS NULL OR column_name=?)
         ORDER BY table_name, ordinal_position", args,
    ).map_err(error)?;
    let mut result = Vec::with_capacity(columns.len());
    for (
        table,
        name,
        attnum,
        data_type,
        type_name,
        nullable,
        key,
        extra,
        default_sql,
        formula,
        comment,
        collation,
    ) in columns
    {
        result.push((
            table,
            Column {
                name,
                data_type,
                nullable: nullable == "YES",
                primary_key: key == "PRI",
                details: ColumnDetails {
                    attnum,
                    type_name,
                    type_schema: collation.unwrap_or_default(),
                    is_array: false,
                    identity: extra,
                    generated: formula.unwrap_or_default(),
                    default_sql,
                    comment,
                },
            },
        ));
    }
    Ok(result)
}

fn details(
    conn: &mut Conn,
    schema: &str,
    exact: Option<&str>,
    objects: &mut [DbObject],
) -> Result<(), String> {
    let targets: HashMap<_, _> = objects
        .iter()
        .enumerate()
        .filter(|(_, o)| matches!(o.kind, Kind::Table | Kind::View))
        .map(|(i, o)| (o.name.clone(), i))
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    // Fetch each family in one query even when a full snapshot is requested.
    let args = (schema, exact, exact);
    for (table, column) in read_columns(conn, schema, exact, None)? {
        if let Some(&i) = targets.get(&table) {
            objects[i].columns.push(column);
        }
    }
    for (label, query) in [
        (
            "Índices",
            "SELECT DISTINCT table_name,index_name FROM information_schema.statistics WHERE table_schema=? AND (? IS NULL OR table_name=?) ORDER BY 1,2",
        ),
        (
            "Restrições",
            "SELECT table_name,constraint_name FROM information_schema.table_constraints WHERE table_schema=? AND (? IS NULL OR table_name=?) AND constraint_type<>'FOREIGN KEY' ORDER BY 1,2",
        ),
        (
            "Chaves estrangeiras",
            "SELECT table_name,constraint_name FROM information_schema.table_constraints WHERE table_schema=? AND (? IS NULL OR table_name=?) AND constraint_type='FOREIGN KEY' ORDER BY 1,2",
        ),
        (
            "Referências",
            "SELECT DISTINCT referenced_table_name,constraint_name FROM information_schema.key_column_usage WHERE referenced_table_schema=? AND (? IS NULL OR referenced_table_name=?) ORDER BY 1,2",
        ),
        (
            "Triggers",
            "SELECT event_object_table,trigger_name FROM information_schema.triggers WHERE trigger_schema=? AND (? IS NULL OR event_object_table=?) ORDER BY 1,2",
        ),
    ] {
        let rows: Vec<(String, String)> = conn.exec(query, args).map_err(error)?;
        for (table, name) in rows {
            if let Some(&i) = targets.get(&table) {
                objects[i]
                    .sections
                    .entry(label.into())
                    .or_default()
                    .push(name);
            }
        }
    }
    Ok(())
}

const VIEW_QUERY: &str = "/*dbear:edit-view*/ SHOW CREATE VIEW ";

/// Convert SHOW CREATE's result into an ALTER of this exact, qualified view.
/// Preserve MySQL's ALGORITHM, SQL SECURITY, DEFINER and CHECK OPTION.
fn view_definition(
    conn: &mut Conn,
    schema: &str,
    query: &str,
) -> Result<(u32, String, String), String> {
    let invalid = "Definição de view MySQL inválida. Reabra o script.";
    let name = query
        .strip_prefix(VIEW_QUERY)
        .and_then(|s| s.strip_prefix(&format!("{}.", quote_ident(schema))))
        .and_then(|s| s.strip_prefix('`'))
        .and_then(|s| s.strip_suffix('`'))
        .ok_or(invalid)?
        .replace("``", "`");
    let quoted = quote_ident(&name);
    let qualified = format!("{}.{quoted}", quote_ident(schema));
    if query != format!("{VIEW_QUERY}{qualified}") {
        return Err(invalid.into());
    }
    let row: mysql::Row = conn
        .query_first(format!("SHOW CREATE VIEW {qualified}"))
        .map_err(error)?
        .ok_or("Não foi possível ler a view. Verifique a permissão SHOW VIEW.")?;
    let ddl: String = row.get(1).ok_or(invalid)?;
    let after_create = ddl.strip_prefix("CREATE ").ok_or(invalid)?;
    let at = database::mysql_sql::tokens(after_create)
        .take_while(|(kind, part)| {
            *kind != database::mysql_sql::Kind::Word || !part.eq_ignore_ascii_case("VIEW")
        })
        .map(|(_, part)| part.len())
        .sum();
    let (options, target) = after_create.split_at(at);
    let body = target
        .strip_prefix(&format!("VIEW {quoted} AS "))
        .or_else(|| target.strip_prefix(&format!("VIEW {qualified} AS ")))
        .ok_or(invalid)?;
    let prefix = format!("ALTER {options}VIEW {qualified} AS");
    Ok((oid(schema, &name), format!("{prefix}\n{body}"), prefix))
}

pub(crate) fn edit_view(
    conn: &mut Conn,
    schema: &str,
    query: &str,
) -> Result<(u32, String), String> {
    view_definition(conn, schema, query).map(|(id, ddl, _)| (id, ddl))
}

pub(crate) fn replace_view(
    conn: &mut Conn,
    schema: &str,
    query: &str,
    original: &str,
    expected: u32,
    sql: &str,
) -> Result<String, String> {
    use database::mysql_sql::{Kind, tokens};
    let (id, current, prefix) = view_definition(conn, schema, query)?;
    if id != expected || current != original {
        return Err("A definição mudou no servidor. Recarregue a view antes de aplicar.".into());
    }
    let command = sql.trim().trim_end_matches(';').trim_end();
    if !command
        .strip_prefix(&prefix)
        .is_some_and(|s| s.starts_with(char::is_whitespace))
    {
        return Err("Mantenha o cabeçalho da view e edite a consulta após AS.".into());
    }
    if tokens(command)
        .any(|(kind, part)| part == ";" || kind == Kind::Comment && part.starts_with("/*!"))
    {
        return Err(
            "Aplique somente uma instrução ALTER VIEW, sem comentários executáveis.".into(),
        );
    }
    if command.contains('\\') && conn.no_backslash_escape() {
        return Err("Use o editor SQL para aplicar escapes com NO_BACKSLASH_ESCAPES.".into());
    }
    conn.query_drop(command).map_err(error)?;
    edit_view(conn, schema, query)
        .map(|(_, text)| text)
        .map_err(|e| format!("View alterada, mas não foi possível recarregá-la. {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requer MySQL local descartável e DBEAR_MYSQL_CATALOG_URL"]
    fn mysql_catalog_scopes() {
        let url = std::env::var("DBEAR_MYSQL_CATALOG_URL").unwrap();
        let opts = mysql::Opts::from_url(&url).unwrap();
        assert_eq!(opts.get_ip_or_hostname(), "127.0.0.1");
        let mut conn = Conn::new(opts).unwrap();
        let db = format!("dbear_catalog_{}", std::process::id());
        let schema = db.as_str();
        conn.query_drop(format!("CREATE DATABASE {schema} CHARACTER SET utf8mb4"))
            .unwrap();
        conn.query_drop(format!("USE {schema}")).unwrap();
        conn.query_drop("SET NAMES utf8mb4").unwrap();
        assert!(databases(&mut conn).unwrap().iter().any(|s| s == schema));
        conn.query_drop("CREATE TABLE IF NOT EXISTS parent(id INT PRIMARY KEY AUTO_INCREMENT, nome VARCHAR(20) DEFAULT 'Água')").unwrap();
        conn.query_drop("CREATE TABLE IF NOT EXISTS child(id INT PRIMARY KEY,pid INT, CONSTRAINT fk_p FOREIGN KEY(pid) REFERENCES parent(id))").unwrap();
        conn.query_drop("CREATE OR REPLACE VIEW `v``s` AS SELECT * FROM parent")
            .unwrap();
        let snapshot = load(&mut conn, schema, &Scope::Full).unwrap();
        let objs = &snapshot.schemas[0].objects;
        let p = objs.iter().find(|o| o.name == "parent").unwrap();
        assert_eq!(p.columns[1].details.default_sql.as_deref(), Some("Água"));
        assert!(p.columns[0].primary_key);
        assert!(p.sections["Referências"].contains(&"fk_p".to_string()));
        let version = column_fingerprint(&p.columns[1]);
        verify_table(
            &mut conn,
            schema,
            "parent",
            p.oid,
            Some(("nome".into(), version)),
        )
        .unwrap();
        conn.query_drop("ALTER TABLE parent ALTER COLUMN nome SET DEFAULT 'Novo'")
            .unwrap();
        assert!(
            verify_table(
                &mut conn,
                schema,
                "parent",
                p.oid,
                Some(("nome".into(), version))
            )
            .is_err()
        );
        conn.query_drop("CREATE TEMPORARY TABLE parent (id INT)")
            .unwrap();
        assert!(verify_table(&mut conn, schema, "parent", p.oid, None).is_err());
        conn.query_drop("DROP TEMPORARY TABLE parent").unwrap();
        let mut partial = load(&mut conn, schema, &Scope::Roots).unwrap();
        for scope in [
            Scope::Names,
            Scope::Group(schema.into(), Kind::Table),
            Scope::Object(schema.into(), Kind::Table, p.oid, p.name.clone()),
            Scope::Search("ID".into(), vec![schema.into()]),
            Scope::Lookup {
                schema: None,
                name: "parent".into(),
            },
            Scope::Sections,
        ] {
            partial.merge(scope.clone(), load(&mut conn, schema, &scope).unwrap());
        }
        assert!(partial.search_parents.unwrap()[schema].contains("parent"));
        assert!(
            !partial.schemas[0]
                .objects
                .iter()
                .find(|o| o.name == "parent")
                .unwrap()
                .columns
                .is_empty()
        );
        let query = format!("{VIEW_QUERY}`{schema}`.`v``s`");
        let (id, old) = edit_view(&mut conn, schema, &query).unwrap();
        let altered = format!("{old} WHERE 1=1");
        assert!(
            replace_view(
                &mut conn,
                schema,
                &query,
                &old,
                id,
                &format!("{old}; SELECT 1")
            )
            .is_err()
        );
        assert!(
            replace_view(&mut conn, schema, &query, &old, id, &altered)
                .unwrap()
                .contains("where")
        );
        assert!(replace_view(&mut conn, schema, &query, &old, id, &old).is_err());
        conn.query_drop(format!("DROP DATABASE {schema}")).unwrap();
    }
}
