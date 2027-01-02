//! SQL Server metadata is always scoped to the workspace schema. Object IDs
//! are local to the selected database. Index IDs are local to their table.
use crate::Client;
use crate::query::rows;
use database::{
    Catalog, CatalogScope as Scope, Column, ColumnDetails, DbObject, Engine, FieldType,
    ObjectKind as Kind, Schema, Sections, TableOptions,
    mssql_sql::{self, literal, quote_ident},
};
use std::collections::{HashMap, HashSet};

type Row = [Option<String>];
fn cell(row: &Row, at: usize) -> &str {
    row.get(at).and_then(Option::as_deref).unwrap_or_default()
}
fn id(row: &Row) -> Result<u32, String> {
    cell(row, 0)
        .parse()
        .map_err(|_| "O SQL Server não retornou a identidade do objeto.".into())
}
async fn list(conn: &mut Client, sql: &str) -> Result<Vec<String>, String> {
    Ok(rows(conn, sql)
        .await?
        .rows
        .into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect())
}

pub(super) async fn databases(conn: &mut Client) -> Result<Vec<String>, String> {
    list(
        conn,
        "SELECT name FROM sys.databases WHERE state=0 AND HAS_DBACCESS(name)=1 ORDER BY name",
    )
    .await
}

async fn sections(conn: &mut Client) -> Sections {
    let mut sections = Sections::new();
    for (group, items) in [
        (
            "Servidor",
            &[
                "Versão",
                "Configurações",
                "Conexões",
                "Bancos de dados",
                "Esperas",
            ][..],
        ),
        (
            "Banco",
            &[
                "Arquivos",
                "Usuários",
                "Permissões",
                "Partições",
                "Estatísticas",
                "Dependências",
            ][..],
        ),
        ("Bloqueios", &["Locks", "Solicitações bloqueadas"][..]),
    ] {
        sections.insert(group.into(), items.iter().map(|v| v.to_string()).collect());
    }
    for (group, sql) in [
        (
            "Papéis",
            "SELECT name FROM sys.database_principals WHERE type='R' ORDER BY name",
        ),
        (
            "Grupos de arquivos",
            "SELECT name FROM sys.filegroups ORDER BY name",
        ),
        (
            "Sessões",
            "SELECT CONCAT(session_id,N' · ',login_name,N' · ',status) FROM sys.dm_exec_sessions WHERE is_user_process=1 ORDER BY session_id",
        ),
    ] {
        if let Ok(names) = list(conn, sql).await {
            sections.insert(group.into(), names);
        }
    }
    sections
}

pub(super) async fn load(
    conn: &mut Client,
    schema: &str,
    scope: &Scope,
) -> Result<Catalog, String> {
    let mut catalog = Catalog {
        engine: Engine::SqlServer,
        default_schema: schema.into(),
        partial: (*scope != Scope::Full).then(|| HashSet::from([scope.clone()])),
        ..Default::default()
    };
    if matches!(scope, Scope::Roots | Scope::Full) {
        let version = list(
            conn,
            "SELECT CONVERT(int,SERVERPROPERTY('ProductMajorVersion'))",
        )
        .await?;
        catalog.server_version_num = version
            .first()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0)
            * 10000;
        let sql=format!("SELECT name, CASE WHEN is_user_defined=1 THEN SCHEMA_NAME(schema_id) ELSE '' END
          FROM sys.types WHERE is_table_type=0 AND (is_user_defined=0 OR schema_id=SCHEMA_ID({})) ORDER BY name",literal(schema));
        catalog.field_types = rows(conn, &sql)
            .await?
            .rows
            .into_iter()
            .map(|row| FieldType {
                name: cell(&row, 0).into(),
                schema: cell(&row, 1).into(),
                ..Default::default()
            })
            .collect();
    }
    if matches!(scope, Scope::Full | Scope::Sections) {
        catalog.sections = sections(conn).await;
    }
    let mut objects = Vec::new();
    match scope {
        Scope::Sections | Scope::Sizes(_) => return Ok(catalog),
        Scope::Roots => {}
        Scope::Search(needle, owners) => {
            if owners.iter().any(|n| n == schema) {
                let s = literal(schema);
                let n = literal(needle);
                let query=format!("SELECT DISTINCT t.name FROM sys.objects t JOIN (
                    SELECT object_id AS parent_id,name FROM sys.columns
                    UNION ALL SELECT object_id,name FROM sys.indexes
                    UNION ALL SELECT parent_object_id,name FROM sys.objects WHERE parent_object_id<>0
                    UNION ALL SELECT referenced_object_id,name FROM sys.foreign_keys
                ) x ON x.parent_id=t.object_id
                WHERE t.schema_id=SCHEMA_ID({s}) AND t.type IN ('U','V')
                  AND CHARINDEX(LOWER({n}),LOWER(x.name))>0");
                let hits = list(conn, &query).await?.into_iter().collect();
                catalog.search_parents = Some(Box::new(HashMap::from([(schema.into(), hits)])));
            }
            return Ok(catalog);
        }
        _ => {
            let kind = match scope {
                Scope::Group(_, k) | Scope::Object(_, k, ..) => Some(*k),
                _ => None,
            };
            let exact = match scope {
                Scope::Lookup { name, .. } | Scope::Object(_, _, _, name) => Some(name.as_str()),
                _ => None,
            };
            objects = names(conn, schema, kind, exact).await?;
            if let Scope::Object(_, _, oid, name) = scope {
                objects.retain(|o| o.oid == *oid && o.name == *name)
            }
            if matches!(scope, Scope::Full | Scope::Object(..)) {
                details(conn, schema, exact, &mut objects).await?;
            }
        }
    }
    catalog.schemas.push(Schema {
        name: schema.to_owned(),
        objects,
    });
    Ok(catalog)
}

fn object(oid: u32, name: &str, kind: Kind) -> DbObject {
    DbObject {
        oid,
        name: name.into(),
        kind,
        routine_name: matches!(kind, Kind::Procedure | Kind::Function | Kind::Aggregate)
            .then(|| name.into()),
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
fn filter(schema: &str, exact: Option<&str>) -> String {
    let mut clause = format!("o.schema_id=SCHEMA_ID({})", literal(schema));
    if let Some(name) = exact {
        clause.push_str(&format!(" AND o.name={}", literal(name)));
    }
    clause
}
async fn names(
    conn: &mut Client,
    schema: &str,
    kind: Option<Kind>,
    exact: Option<&str>,
) -> Result<Vec<DbObject>, String> {
    let predicate = filter(schema, exact);
    let mut result = Vec::new();
    let wanted = |k| kind.is_none_or(|x| x == k);
    if wanted(Kind::DataType) {
        let sql = format!(
            "SELECT user_type_id,name,CASE WHEN is_table_type=0 AND is_assembly_type=0 THEN TYPE_NAME(system_type_id) END FROM sys.types o WHERE is_user_defined=1 AND {predicate}"
        );
        for row in rows(conn, &sql).await?.rows {
            let mut alias = object(id(&row)?, cell(&row, 1), Kind::DataType);
            alias.return_type = row.get(2).cloned().flatten();
            result.push(alias);
        }
    }
    let types = [
        ("U", Kind::Table),
        ("V", Kind::View),
        ("SN", Kind::Synonym),
        ("SO", Kind::Sequence),
        ("P", Kind::Procedure),
        ("PC", Kind::Procedure),
        ("FN", Kind::Function),
        ("TF", Kind::Function),
        ("IF", Kind::Function),
        ("FS", Kind::Function),
        ("FT", Kind::Function),
        ("TR", Kind::Trigger),
        ("TA", Kind::Trigger),
        ("AF", Kind::Aggregate),
    ];
    let codes = types
        .iter()
        .filter(|(_, k)| wanted(*k))
        .map(|(code, _)| format!("'{code}'"))
        .collect::<Vec<_>>();
    if !codes.is_empty() {
        let sql=format!("SELECT o.object_id,o.name,CONVERT(nvarchar(2),o.type),CONVERT(nvarchar(4000),ep.value),f.name,a.kb
          FROM sys.objects o
          LEFT JOIN sys.extended_properties ep ON ep.class=1 AND ep.major_id=o.object_id AND ep.minor_id=0 AND ep.name='MS_Description'
          LEFT JOIN sys.indexes i ON i.object_id=o.object_id AND i.index_id IN (0,1)
          LEFT JOIN sys.data_spaces f ON f.data_space_id=i.data_space_id
          OUTER APPLY (SELECT SUM(u.used_pages)*8 AS kb FROM sys.partitions p JOIN sys.allocation_units u
            ON (u.type IN (1,3) AND u.container_id=p.hobt_id) OR (u.type=2 AND u.container_id=p.partition_id)
            WHERE p.object_id=o.object_id) a
          WHERE {predicate} AND o.is_ms_shipped=0 AND o.type IN ({})",codes.join(","));
        for row in rows(conn, &sql).await?.rows {
            let ty = cell(&row, 2).trim();
            let Some((_, k)) = types.iter().find(|(code, _)| *code == ty) else {
                continue;
            };
            let mut obj = object(id(&row)?, cell(&row, 1), *k);
            if *k == Kind::Table {
                obj.table_options = Some(TableOptions {
                    owner: String::new(),
                    comment: cell(&row, 3).into(),
                    tablespace: cell(&row, 4).into(),
                    row_security: false,
                    force_security: false,
                });
                obj.size = cell(&row, 5).parse::<u64>().ok().map(|n| {
                    if n >= 1024 {
                        format!("{:.1} MiB", n as f64 / 1024.)
                    } else {
                        format!("{n} KiB")
                    }
                });
            }
            if matches!(ty, "TF" | "IF" | "FT") {
                obj.return_type = Some("TABLE".into());
            }
            result.push(obj);
        }
    }
    let routines: HashMap<_, _> = result
        .iter_mut()
        .filter(|o| o.routine_name.is_some())
        .map(|o| (o.oid, o))
        .collect();
    if !routines.is_empty() {
        let mut routines = routines;
        let sql=format!("SELECT o.object_id,p.name,CONVERT(int,p.is_output),p.parameter_id,TYPE_NAME(p.user_type_id)
            FROM sys.parameters p JOIN sys.objects o ON o.object_id=p.object_id WHERE {predicate} ORDER BY o.object_id,p.parameter_id");
        for row in rows(conn, &sql).await?.rows {
            let Some(obj) = routines.get_mut(&id(&row)?) else {
                continue;
            };
            if cell(&row, 3) == "0" {
                obj.return_type = Some(cell(&row, 4).into());
            } else {
                let mode = if cell(&row, 2) == "1" { "OUT" } else { "IN" };
                obj.sections
                    .entry("Parâmetros".into())
                    .or_default()
                    .push(format!("{mode} {}", cell(&row, 1)));
            }
        }
    }
    result.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    Ok(result)
}

// All columns for a scope are loaded together, including membership of composite keys.
async fn columns(
    conn: &mut Client,
    schema: &str,
    exact: Option<&str>,
) -> Result<Vec<(u32, Column)>, String> {
    let sql = format!(
        r#"SELECT o.object_id,c.name,c.column_id,t.name,
        CASE WHEN t.is_user_defined=1 THEN QUOTENAME(SCHEMA_NAME(t.schema_id))+N'.'+QUOTENAME(t.name)
             WHEN t.name IN ('char','varchar','binary','varbinary','nchar','nvarchar') THEN
                CONCAT(t.name,'(',CASE WHEN c.max_length=-1 THEN 'max' ELSE CONVERT(varchar(10),c.max_length / CASE WHEN t.name IN ('nchar','nvarchar') THEN 2 ELSE 1 END) END,')')
             WHEN t.name IN ('decimal','numeric') THEN CONCAT(t.name,'(',c.precision,',',c.scale,')')
             WHEN t.name IN ('time','datetime2','datetimeoffset') THEN CONCAT(t.name,'(',c.scale,')')
             ELSE t.name END,
        CONVERT(int,c.is_nullable),CASE WHEN pk.column_id IS NULL THEN 0 ELSE 1 END,
        CASE WHEN c.is_identity=1 THEN CONCAT('IDENTITY(',CONVERT(nvarchar(50),ic.seed_value),',',CONVERT(nvarchar(50),ic.increment_value),')') ELSE '' END,
        CASE WHEN c.is_computed=1 THEN COALESCE(cc.definition,N'COMPUTED') WHEN c.generated_always_type<>0 THEN c.generated_always_type_desc COLLATE DATABASE_DEFAULT
             WHEN c.system_type_id=189 THEN 'ROWVERSION' ELSE '' END,
        dc.definition,CONVERT(nvarchar(4000),ep.value),c.collation_name
      FROM sys.columns c JOIN sys.objects o ON o.object_id=c.object_id
      JOIN sys.types t ON t.user_type_id=c.user_type_id
      LEFT JOIN sys.identity_columns ic ON ic.object_id=c.object_id AND ic.column_id=c.column_id
      LEFT JOIN sys.computed_columns cc ON cc.object_id=c.object_id AND cc.column_id=c.column_id
      LEFT JOIN sys.default_constraints dc ON dc.object_id=c.default_object_id
      LEFT JOIN sys.extended_properties ep ON ep.class=1 AND ep.major_id=c.object_id AND ep.minor_id=c.column_id AND ep.name='MS_Description'
      LEFT JOIN (SELECT k.object_id,k.column_id FROM sys.index_columns k JOIN sys.indexes i
        ON k.object_id=i.object_id AND k.index_id=i.index_id WHERE i.is_primary_key=1 AND k.key_ordinal>0
      ) pk ON pk.object_id=c.object_id AND pk.column_id=c.column_id
      WHERE {} AND o.type IN ('U','V') ORDER BY o.object_id,c.column_id"#,
        filter(schema, exact)
    );
    let mut result = vec![];
    for row in rows(conn, &sql).await?.rows {
        result.push((
            id(&row)?,
            Column {
                name: cell(&row, 1).into(),
                data_type: cell(&row, 4).into(),
                nullable: cell(&row, 5) == "1",
                primary_key: cell(&row, 6) == "1",
                details: ColumnDetails {
                    attnum: cell(&row, 2)
                        .parse()
                        .map_err(|_| "Posição de coluna inválida.")?,
                    type_name: cell(&row, 3).into(),
                    type_schema: cell(&row, 11).into(),
                    identity: cell(&row, 7).into(),
                    generated: cell(&row, 8).into(),
                    default_sql: row.get(9).cloned().flatten(),
                    comment: cell(&row, 10).into(),
                    is_array: false,
                },
            },
        ));
    }
    Ok(result)
}

async fn details(
    conn: &mut Client,
    schema: &str,
    exact: Option<&str>,
    objects: &mut [DbObject],
) -> Result<(), String> {
    let mut targets: HashMap<_, _> = objects
        .iter_mut()
        .filter(|o| matches!(o.kind, Kind::Table | Kind::View))
        .map(|o| (o.oid, o))
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    for (oid, col) in columns(conn, schema, exact).await? {
        if let Some(obj) = targets.get_mut(&oid) {
            obj.columns.push(col);
        }
    }
    let sql=format!("SELECT x.parent_id,x.name,x.label FROM (
       SELECT object_id AS parent_id,name,N'Índices' AS label FROM sys.indexes WHERE name IS NOT NULL AND is_hypothetical=0
       UNION ALL SELECT parent_object_id,name,
          CASE WHEN type='F' THEN N'Chaves estrangeiras' WHEN type IN ('TR','TA') THEN N'Triggers' ELSE N'Restrições' END
          FROM sys.objects WHERE type IN ('TR','TA','PK','UQ','C','D','F')
       UNION ALL SELECT referenced_object_id,name,N'Referências' FROM sys.foreign_keys
    ) x JOIN sys.objects o ON o.object_id=x.parent_id WHERE {} ORDER BY 1,2",filter(schema,exact));
    for row in rows(conn, &sql).await?.rows {
        if let Some(obj) = targets.get_mut(&id(&row)?) {
            obj.sections
                .entry(cell(&row, 2).into())
                .or_default()
                .push(cell(&row, 1).into());
        }
    }
    Ok(())
}

pub fn column_fingerprint(col: &Column) -> i32 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let d = &col.details;
    let mut hash = DefaultHasher::new();
    (
        &col.name,
        &col.data_type,
        col.nullable,
        col.primary_key,
        d.attnum,
        &d.type_name,
        &d.type_schema,
        &d.identity,
        &d.generated,
        &d.default_sql,
        &d.comment,
    )
        .hash(&mut hash);
    hash.finish() as i32
}

pub(super) async fn verify_table(
    conn: &mut Client,
    schema: &str,
    table: &str,
    oid: u32,
    column: Option<(String, i32)>,
) -> Result<(), String> {
    let sql = format!(
        "SELECT o.object_id,o.name FROM sys.tables o WHERE {} AND o.object_id={oid}",
        filter(schema, Some(table))
    );
    if !rows(conn, &sql)
        .await?
        .rows
        .first()
        .is_some_and(|row| cell(row, 1) == table)
    {
        return Err("A tabela mudou ou está indisponível. Atualize o catálogo.".into());
    }
    if let Some((name, fingerprint)) = column
        && !columns(conn, schema, Some(table))
            .await?
            .iter()
            .any(|(id, c)| *id == oid && c.name == name && column_fingerprint(c) == fingerprint)
    {
        return Err("A coluna mudou. Reabra a edição pelo Explorador.".into());
    }
    Ok(())
}

mod definition;
#[cfg(test)]
mod tests;
pub use definition::module_ddl;
pub(super) use definition::{edit_definition, replace_definition};
