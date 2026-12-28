//! Only a single, direct projection can be edited. SQL syntax is a first
//! filter; PostgreSQL supplies the physical identity of each result column.
use database::{ColumnKeys, ForeignReference, GridColumn, GridTarget, ResultSet};
use sqlparser::{
    ast::{
        Expr, GroupByExpr, Ident, ObjectNamePart, Query, SelectItem,
        SelectItemQualifiedWildcardKind, SetExpr, Statement, TableFactor, Visit, Visitor,
    },
    dialect::PostgreSqlDialect,
    parser::Parser,
    tokenizer::Tokenizer,
};
use std::{collections::HashSet, ops::ControlFlow};
use tokio_postgres::{Client, types::Type};

const SIMPLE: &str = "A edição exige um único SELECT simples de uma tabela.";
const DIRECT: &str = "Selecione apenas colunas da tabela, sem cálculos ou repetições.";
const CHANGED: &str =
    "A origem das colunas não corresponde ao resultado. Execute a consulta novamente.";
const KEY: &str = "Inclua a chave primária completa ou uma coluna UNIQUE NOT NULL na consulta.";

struct Projection {
    schema: Option<String>,
    table: String,
    // Empty for * or alias.*. Otherwise these are input names, never aliases.
    columns: Vec<String>,
}

fn name(id: &Ident) -> String {
    if id.quote_style.is_some() {
        id.value.clone()
    } else {
        id.value.to_ascii_lowercase()
    }
}

// A nested query can also occur in WHERE, ORDER BY or LIMIT. Functions in
// ORDER BY can multiply rows even when SELECT contains only plain columns.
#[derive(Default)]
struct SingleSelect {
    seen: bool,
}

impl Visitor for SingleSelect {
    type Break = ();

    fn pre_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
        if self.seen {
            return ControlFlow::Break(());
        }
        self.seen = true;
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if matches!(expr, Expr::Function(_)) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}

fn single_query(sql: &str) -> Result<Box<Query>, &'static str> {
    // Bound the work on the session thread, including long left-associative
    // expressions whose resulting tree can be deeper than the parser stack.
    if sql.len() > 128 * 1024 {
        return Err(SIMPLE);
    }
    let dialect = PostgreSqlDialect {};
    let tokens = Tokenizer::new(&dialect, sql)
        .tokenize()
        .map_err(|_| SIMPLE)?;
    if tokens.len() > 1024 {
        return Err(SIMPLE);
    }
    let statements = Parser::new(&dialect)
        .with_recursion_limit(12)
        .with_tokens(tokens)
        .parse_statements()
        .map_err(|_| SIMPLE)?;
    let mut statements = statements.into_iter();
    let (Some(Statement::Query(query)), None) = (statements.next(), statements.next()) else {
        return Err(SIMPLE);
    };
    Ok(query)
}

#[cfg(test)]
fn projection(sql: &str) -> Result<Projection, &'static str> {
    direct_projection(single_query(sql)?.as_ref())
}

fn direct_projection(query: &Query) -> Result<Projection, &'static str> {
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err("Use um SELECT simples, sem UNION, INTERSECT ou EXCEPT.");
    };
    if query.with.is_some() {
        return Err("Consultas com WITH são somente leitura na grade.");
    }
    if !query.locks.is_empty() || !query.pipe_operators.is_empty() || select.into.is_some() {
        return Err(SIMPLE);
    }
    if select.distinct.is_some()
        || select.having.is_some()
        || !select.named_window.is_empty()
        || !matches!(&select.group_by, GroupByExpr::Expressions(items, _) if items.is_empty())
    {
        return Err("A edição não aceita DISTINCT, agrupamentos ou janelas.");
    }
    if query.visit(&mut SingleSelect::default()).is_break() {
        return Err("Consultas com funções ou subconsultas são somente leitura na grade.");
    }
    let [from] = select.from.as_slice() else {
        return Err(SIMPLE);
    };
    let TableFactor::Table {
        name: relation,
        args: None,
        sample: None,
        inheritance: None,
        alias,
        ..
    } = &from.relation
    else {
        return Err(SIMPLE);
    };
    if !from.joins.is_empty() {
        return Err("A edição exige uma única tabela, sem JOIN.");
    }
    if alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
        return Err(SIMPLE);
    }
    let (schema, table) = match relation.0.as_slice() {
        [ObjectNamePart::Identifier(t)] => (None, name(t)),
        [ObjectNamePart::Identifier(s), ObjectNamePart::Identifier(t)] => (Some(name(s)), name(t)),
        _ => return Err(SIMPLE),
    };
    let mut columns = Vec::new();
    for item in &select.projection {
        let expr = match item {
            SelectItem::Wildcard(_)
            | SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::ObjectName(_), _)
                if select.projection.len() == 1 =>
            {
                break;
            }
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => e,
            _ => return Err(DIRECT),
        };
        let id = match expr {
            Expr::Identifier(id) => id,
            Expr::CompoundIdentifier(ids) => ids.last().ok_or(DIRECT)?,
            _ => return Err(DIRECT),
        };
        columns.push(name(id));
    }
    if select.projection.is_empty() || columns.iter().collect::<HashSet<_>>().len() != columns.len()
    {
        return Err(DIRECT);
    }
    Ok(Projection {
        schema,
        table,
        columns,
    })
}

pub(super) async fn identify(
    client: &Client,
    sql: &str,
    set: &mut ResultSet,
) -> Result<GridTarget, String> {
    let query = single_query(sql)?;
    if set.columns.is_empty() {
        return Err(SIMPLE.into());
    }
    // Parse + Describe only. Never execute the editor's statement a second time.
    let statement = client
        .prepare(sql)
        .await
        .map_err(|_| "O PostgreSQL não conseguiu confirmar a origem da consulta.")?;
    let fields = statement.columns();
    if !statement.params().is_empty()
        || !fields
            .iter()
            .map(|f| f.name())
            .eq(set.columns.iter().map(String::as_str))
    {
        return Err(CHANGED.into());
    }
    set.column_types = fields
        .iter()
        .map(|f| {
            let ty = f.type_();
            if let tokio_postgres::types::Kind::Array(element) = ty.kind() {
                format!("{}[]", element.name())
            } else {
                ty.name().to_owned()
            }
        })
        .collect();
    let (keys, target) = tokio::join!(
        column_keys(client, fields),
        editable_target(client, &query, fields, set)
    );
    set.column_keys = keys?;
    target
}

// Pair conkey and confkey by position, including composite foreign keys.
// The protocol supplies origins even when the SELECT renames a column.
const KEYS: &str = r#"
SELECT src.pos, k.contype = 'p', k.confrelid, ns.nspname::text,
       dst.relname::text, attr.attname::text
FROM pg_catalog.unnest($1::oid[]) WITH ORDINALITY AS src(rel, pos)
JOIN pg_catalog.pg_constraint k ON k.conrelid = src.rel AND k.contype IN ('p','f')
CROSS JOIN LATERAL pg_catalog.generate_subscripts(k.conkey, 1) AS idx(i)
LEFT JOIN pg_catalog.pg_class dst ON dst.oid = k.confrelid
LEFT JOIN pg_catalog.pg_namespace ns ON ns.oid = dst.relnamespace
LEFT JOIN pg_catalog.pg_attribute attr ON attr.attrelid = k.confrelid
    AND attr.attnum = k.confkey[idx.i] AND NOT attr.attisdropped
WHERE src.rel <> 0 AND k.conkey[idx.i] = ($2::smallint[])[src.pos::int]
ORDER BY src.pos, ns.nspname, dst.relname, attr.attname"#;

async fn column_keys(
    client: &Client,
    fields: &[tokio_postgres::Column],
) -> Result<Vec<ColumnKeys>, String> {
    let (oids, nums): (Vec<_>, Vec<_>) = fields
        .iter()
        .map(|f| (f.table_oid().unwrap_or(0), f.column_id().unwrap_or(0)))
        .unzip();
    if oids.iter().all(|&oid| oid == 0) {
        return Ok(Vec::new());
    }
    let mut keys: Vec<_> = fields.iter().map(|_| ColumnKeys::default()).collect();
    let rows = client
        .query_typed(KEYS, &[(&oids, Type::OID_ARRAY), (&nums, Type::INT2_ARRAY)])
        .await
        .map_err(|_| "Não foi possível consultar as chaves da grade.")?;
    for row in rows {
        let key = &mut keys[row.get::<_, i64>(0) as usize - 1];
        if row.get::<_, bool>(1) {
            key.primary = true;
        } else if let (Some(schema), Some(table), Some(column)) =
            (row.get(3), row.get(4), row.get(5))
        {
            let oid = row.get(2);
            if !key
                .references
                .iter()
                .any(|r| r.oid == oid && r.column == column)
            {
                key.references.push(ForeignReference {
                    oid,
                    schema,
                    table,
                    column,
                });
            }
        }
    }
    Ok(keys)
}

async fn editable_target(
    client: &Client,
    query: &Query,
    fields: &[tokio_postgres::Column],
    set: &ResultSet,
) -> Result<GridTarget, String> {
    let source = direct_projection(query)?;
    if set.columns.iter().collect::<HashSet<_>>().len() != set.columns.len() {
        return Err("O resultado precisa de nomes de colunas únicos.".into());
    }
    let oid = fields[0].table_oid().ok_or(DIRECT)?;
    let mut attnums = Vec::with_capacity(fields.len());
    for field in fields {
        if field.table_oid() != Some(oid) {
            return Err(CHANGED.into());
        }
        attnums.push(field.column_id().ok_or(DIRECT)?);
    }
    let target = resolve(client, oid, &attnums).await?;
    if source.table != target.table
        || source.schema.is_some_and(|s| {
            s != target.schema && !(s == "pg_temp" && target.schema.starts_with("pg_temp_"))
        })
        || (!source.columns.is_empty()
            && !source
                .columns
                .iter()
                .eq(target.columns.iter().map(|c| &c.name)))
    {
        return Err(CHANGED.into());
    }
    let keys: Vec<_> = target
        .columns
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.key.then_some(i))
        .collect();
    let mut seen = HashSet::new();
    for row in &set.rows {
        if row.len() != fields.len() {
            return Err(CHANGED.into());
        }
        let key = keys
            .iter()
            .map(|&i| row[i].as_deref().ok_or(KEY))
            .collect::<Result<Vec<_>, _>>()?;
        if !seen.insert(key) {
            return Err("A mesma chave aparece em mais de uma linha do resultado.".into());
        }
    }
    Ok(target)
}

// indkey is a zero-based int2vector. INCLUDE columns are not part of the
// uniqueness guarantee. Older versions may lack indnkeyatts or attgenerated.
const METADATA: &str = r#"
WITH candidates AS (
    SELECT i.indisprimary, i.indexrelid,
           (i.indkey::smallint[])[0:COALESCE((pg_catalog.to_jsonb(i)->>'indnkeyatts')::int,
                                             i.indnatts) - 1] AS keys
      FROM pg_catalog.pg_index i
     WHERE i.indrelid = $1 AND i.indisunique AND i.indimmediate
       AND i.indisvalid AND i.indisready AND i.indislive
       AND i.indpred IS NULL AND i.indexprs IS NULL
), chosen AS (
    SELECT keys FROM candidates
     WHERE keys <@ $2 AND (indisprimary OR (
           pg_catalog.cardinality(keys) = 1 AND EXISTS (
               SELECT FROM pg_catalog.pg_attribute k
                WHERE k.attrelid = $1 AND k.attnum = ANY(keys) AND k.attnotnull)))
     ORDER BY indisprimary DESC, indexrelid
     LIMIT 1
)
SELECT n.nspname::text, c.relname::text, a.attname::text, a.attnum,
       COALESCE(a.attnum = ANY(chosen.keys), false),
       COALESCE(pg_catalog.to_jsonb(a)->>'attgenerated', '') <> '' OR
           COALESCE(pg_catalog.to_jsonb(a)->>'attidentity', '') = 'a',
       a.atthasdef OR COALESCE(pg_catalog.to_jsonb(a)->>'attidentity', '') <> '',
       pg_catalog.format_type(a.atttypid, a.atttypmod), NOT a.attnotnull
  FROM pg_catalog.pg_class c
  JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
  CROSS JOIN pg_catalog.unnest($2::smallint[]) WITH ORDINALITY AS p(num, pos)
  JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = p.num
  LEFT JOIN chosen ON true
 WHERE c.oid = $1 AND NOT a.attisdropped
   AND (c.relkind = 'p' OR (c.relkind = 'r' AND NOT EXISTS (
         SELECT FROM pg_catalog.pg_inherits h WHERE h.inhparent = c.oid)))
   AND n.nspname <> 'information_schema'
   AND (n.nspname NOT LIKE 'pg!_%' ESCAPE '!' OR n.oid = pg_catalog.pg_my_temp_schema())
   AND NOT EXISTS (SELECT FROM pg_catalog.pg_rewrite r WHERE r.ev_class = c.oid
                   AND r.ev_type IN ('2','3','4') AND r.ev_enabled <> 'D')
 ORDER BY p.pos"#;

/// Also used by the save path under a table lock. Never trust column metadata
/// from the grid, and preserve the order of the projection rather than attnum.
pub(super) async fn resolve(
    client: &Client,
    oid: u32,
    attnums: &[i16],
) -> Result<GridTarget, String> {
    if attnums.is_empty()
        || attnums.iter().any(|&n| n <= 0)
        || attnums.iter().collect::<HashSet<_>>().len() != attnums.len()
    {
        return Err(DIRECT.into());
    }
    let rows = client
        .query_typed(METADATA, &[(&oid, Type::OID), (&attnums, Type::INT2_ARRAY)])
        .await
        .map_err(|_| "Não foi possível consultar as chaves e colunas no PostgreSQL.")?;
    if rows.len() != attnums.len() {
        return Err("A origem não é uma tabela editável ou sua estrutura foi alterada.".into());
    }
    let columns: Vec<_> = rows
        .iter()
        .map(|row| GridColumn {
            name: row.get(2),
            attnum: row.get(3),
            key: row.get(4),
            generated: row.get(5),
            defaulted: row.get(6),
            data_type: row.get(7),
            nullable: row.get(8),
        })
        .collect();
    if !columns.iter().any(|c| c.key) || columns.iter().any(|c| c.key && c.nullable) {
        return Err(KEY.into());
    }
    Ok(GridTarget {
        oid,
        schema: rows[0].get(0),
        table: rows[0].get(1),
        columns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_direct_columns_and_quoted_names_not_output_aliases() {
        let source = projection(
            r#"
            /* JOIN */ SELECT t."Id" AS codigo, t.Nome
            FROM "Gestão"."Itens.SQL" AS t
            WHERE t.ativo AND t.nome <> 'x; DELETE' ORDER BY codigo DESC LIMIT 20 OFFSET 2;
        "#,
        )
        .unwrap();
        assert_eq!(source.schema.as_deref(), Some("Gestão"));
        assert_eq!(source.table, "Itens.SQL");
        assert_eq!(source.columns, ["Id", "nome"]);
        for sql in [
            "select * from tabela",
            "select t.* from pg_temp.tabela t where id = 1",
        ] {
            assert!(projection(sql).unwrap().columns.is_empty());
        }
    }

    #[test]
    fn rejects_ambiguous_queries_before_preparing_anything() {
        for sql in [
            "select 1",
            "select * from a; delete from a",
            "with x as (select * from a) select * from x",
            "update a set valid = true returning *",
            "select a.* from a join b using(id)",
            "select a.* from a, b",
            "select id, id as n from a",
            "select *, id from a",
            "select id, amount + 1 from a",
            "select id::text from a",
            "select distinct id from a",
            "select id from a group by id",
            "select * from a union all select * from a",
            "select * from (select * from a) b",
            "select * from a where exists (select 1)",
            "select id from a order by generate_series(1,3)",
            "select * from a limit (select 3)",
            "select * from generate_series(1,3)",
            "select id into b from a",
            "select * from a for update",
        ] {
            assert!(projection(sql).is_err(), "{sql}");
        }
        let deep = format!(
            "select * from a where {}true{}",
            "(".repeat(50),
            ")".repeat(50)
        );
        assert!(projection(&deep).is_err());
    }
}
