use super::{describe, grid_save, query};
use database::{
    Event, QueryResult,
    postgres_sql::{Kind, tokens},
};
use grid_save::quote;
use tokio_postgres::{Client, types::Type};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Object {
    View,
    Routine,
}

const CHANGED: &str = "A definição mudou no PostgreSQL. Guarde o rascunho e recarregue o script para comparar as versões.";

/// Compare the name and, for routines, the declaration through the closing
/// parenthesis. PostgreSQL treats a different input signature as a new overload.
fn declaration(sql: &str) -> Option<(Object, Vec<(Kind, &str)>)> {
    let mut parts = tokens(sql).filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment));
    let mut head = Vec::new();
    for keyword in ["CREATE", "OR", "REPLACE"] {
        let part = parts.next()?;
        if part.0 != Kind::Word || !part.1.eq_ignore_ascii_case(keyword) {
            return None;
        }
        head.push(part);
    }
    let mut kind = parts.next()?;
    if kind.1.eq_ignore_ascii_case("TEMPORARY") {
        head.push(kind);
        kind = parts.next()?;
    }
    let view = kind.1.eq_ignore_ascii_case("VIEW");
    if !view
        && !kind.1.eq_ignore_ascii_case("FUNCTION")
        && !kind.1.eq_ignore_ascii_case("PROCEDURE")
    {
        return None;
    }
    head.push(kind);
    for part in [parts.next()?, parts.next()?, parts.next()?] {
        head.push(part);
    }
    if head[head.len() - 2].1 != "." || !matches!(head.last()?.0, Kind::Word | Kind::Identifier) {
        return None;
    }
    if !view {
        let opening = parts.next()?;
        if opening.1 != "(" {
            return None;
        }
        head.push(opening);
        let mut depth = 1;
        for part in parts {
            head.push(part);
            match part.1 {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Some((Object::Routine, head));
            }
        }
        return None;
    }
    Some((Object::View, head))
}

fn matching_declaration(original: &str, edited: &str) -> Option<Object> {
    declaration(original)
        .zip(declaration(edited))
        .and_then(|((object, a), (other, b))| {
            (object == other
                && a.len() == b.len()
                && a.into_iter().zip(b).all(|((ak, a), (bk, b))| {
                    ak == bk
                        && if ak == Kind::Word {
                            a.eq_ignore_ascii_case(b)
                        } else {
                            a == b
                        }
                }))
            .then_some(object)
        })
}

fn source(result: &QueryResult) -> Option<&str> {
    let [set] = result.sets.as_slice() else {
        return None;
    };
    let [row] = set.rows.as_slice() else {
        return None;
    };
    let [Some(sql)] = row.as_slice() else {
        return None;
    };
    (!result.truncated && result.cursor.is_none()).then_some(sql)
}

async fn lock_view(client: &Client, schema: &str, oid: u32) -> Result<(), String> {
    let target = client
        .query_typed_opt(
            "SELECT c.relname::text, c.relnamespace = pg_catalog.pg_my_temp_schema()
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.oid = $1 AND n.nspname::text = $2 AND c.relkind = 'v'",
            &[(&oid, Type::OID), (&schema, Type::TEXT)],
        )
        .await
        .map_err(describe)?
        .ok_or(CHANGED)?;
    let schema = quote(schema);
    let name = format!("{schema}.{}", quote(target.get(0)));
    let temporary = target.get::<_, bool>(1);
    // SET SCHEMA to the existing schema locks only the view itself. LOCK TABLE
    // would also lock the view's dependencies, even with ONLY. PostgreSQL
    // doesn't allow SET SCHEMA on temporary views, which can be locked directly.
    let lock = if temporary {
        format!("LOCK TABLE ONLY {name} IN ACCESS EXCLUSIVE MODE")
    } else {
        format!("ALTER VIEW {name} SET SCHEMA {schema}")
    };
    client.batch_execute(&lock).await.map_err(describe)?;
    let verified: bool = client
        .query_typed_opt(
            "SELECT pg_catalog.to_regclass($2)::pg_catalog.oid IS NOT DISTINCT FROM c.oid
                AND (pg_catalog.current_setting('transaction_isolation')
                    IN ('read committed', 'read uncommitted')
                    OR (c.xmax::text = '0' AND r.xmax::text = '0'))
             FROM pg_catalog.pg_class c JOIN pg_catalog.pg_rewrite r ON r.ev_class = c.oid
             WHERE c.oid = $1 AND c.relkind = 'v' AND r.rulename = '_RETURN'",
            &[(&oid, Type::OID), (&name, Type::TEXT)],
        )
        .await
        .map_err(describe)?
        .map(|row| row.get(0))
        .unwrap_or_default();
    // A fixed transaction snapshot can still expose an old catalog row after
    // taking the lock. Reject an xmax conservatively since it can be a
    // MultiXact, an aborted change or a version closed outside the snapshot.
    if !verified {
        return Err(CHANGED.into());
    }
    Ok(())
}

async fn lock_routine(client: &Client, schema: &str, oid: u32) -> Result<(), String> {
    let target = client
        .query_typed_opt(
            "SELECT p.proname::text, ARRAY(
                 SELECT pg_catalog.format_type(arg.oid, NULL)
                 FROM pg_catalog.unnest(p.proargtypes) WITH ORDINALITY AS arg(oid, pos)
                 ORDER BY arg.pos
             ), pg_catalog.format('dbear_guard_%s_%s', pg_catalog.pg_backend_pid(), pg_catalog.txid_current())
             FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.oid = $1 AND n.nspname::text = $2 AND p.prokind IN ('f', 'w', 'p')",
            &[(&oid, Type::OID), (&schema, Type::TEXT)],
        )
        .await
        .map_err(describe)?
        .ok_or(CHANGED)?;
    let name = quote(target.get(0));
    let argument_types: Vec<String> = target.get(1);
    let temp_name = quote(target.get(2));
    let schema = quote(schema);
    let arguments = argument_types
        .iter()
        .map(|argument| format!("IN {argument}"))
        .collect::<Vec<_>>()
        .join(", ");
    // Renaming and restoring an exact routine locks the object and writes its
    // own catalog tuple. Native DDL outside DBear must use those same locks,
    // including on releases that don't take an object lock for CREATE OR REPLACE.
    // The name is restored before comparing the definition or executing the edit.
    client
        .batch_execute(&format!(
            "ALTER ROUTINE {schema}.{name}({arguments}) RENAME TO {temp_name}"
        ))
        .await
        .map_err(describe)?;
    let temporary = format!("{schema}.{temp_name}({})", argument_types.join(", "));
    let moved = client
        .query_typed_one(
            "SELECT pg_catalog.to_regprocedure($1)::pg_catalog.oid",
            &[(&temporary, Type::TEXT)],
        )
        .await
        .map_err(describe)?
        .get::<_, Option<u32>>(0);
    if moved != Some(oid) {
        return Err(CHANGED.into());
    }
    client
        .batch_execute(&format!(
            "ALTER ROUTINE {schema}.{temp_name}({arguments}) RENAME TO {name}"
        ))
        .await
        .map_err(describe)
}

pub(super) async fn apply(
    client: &Client,
    sql: &str,
    original: &str,
    definition_query: &str,
    schema: &str,
    oid: u32,
    autocommit: bool,
) -> Event {
    let Some(object) = matching_declaration(original, sql) else {
        return Event::Error(
            "Mantenha CREATE OR REPLACE, o nome qualificado e a assinatura do objeto desta aba."
                .into(),
        );
    };
    let write = async {
        match object {
            Object::View => lock_view(client, schema, oid).await?,
            Object::Routine => lock_routine(client, schema, oid).await?,
        }
        let current = query::run(client, definition_query, query::Mode::Limited)
            .await
            .map_err(describe)?;
        if source(&current) != Some(original) {
            return Err(CHANGED.into());
        }
        let standard_strings: String = client
            .query_one("SHOW standard_conforming_strings", &[])
            .await
            .map_err(describe)?
            .get(0);
        if standard_strings != "on" {
            return Err(
                "Ative standard_conforming_strings na sessão para aplicar a definição.".into(),
            );
        }
        // The extended protocol parses exactly one statement, including SQL
        // standard routine bodies that contain their own semicolons.
        let definition = client.prepare(sql).await.map_err(describe)?;
        client.execute(&definition, &[]).await.map_err(describe)?;
        let mut updated = query::run(client, definition_query, query::Mode::Limited)
            .await
            .map_err(describe)?;
        if !source(&updated).is_some_and(|updated| matching_declaration(sql, updated).is_some()) {
            return Err("O objeto mudou durante a aplicação da definição.".into());
        }
        updated.read_query = false;
        Ok(updated)
    };
    match grid_save::transact(client, autocommit, |_| write).await {
        Ok((result, _)) => Event::Finished(result),
        Err(grid_save::SaveError::Rejected(message)) => Event::Error(message),
        Err(grid_save::SaveError::Uncertain(message)) => Event::Disconnected(message),
    }
}
