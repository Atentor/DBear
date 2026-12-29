//! Apply one definition to the object bound to the editor tab.
use super::{Compiled, Object, execute_one, owner_insertion, snapshot, validate, with_connection};
use crate::{Failure, Result, dictionary::Dictionary};
use database::{
    OracleContext, Profile,
    oracle_sql::{Kind, checked_statements, tokens},
};
use std::borrow::Cow;

pub fn supports_definition_edit(kind: &str) -> bool {
    matches!(
        kind,
        "PROCEDURE"
            | "FUNCTION"
            | "PACKAGE"
            | "PACKAGE BODY"
            | "TYPE"
            | "TYPE BODY"
            | "TRIGGER"
            | "VIEW"
            | "SYNONYM"
    )
}

/// The returned source and its diagnostic coordinates share the same Oracle read snapshot.
pub fn compile_definition(
    profile: &Profile,
    password: &str,
    context: Option<OracleContext>,
    object: &Object,
    original: &str,
    edited: &str,
) -> std::result::Result<Compiled, String> {
    let replacement = (edited != original)
        .then(|| replacement(object, edited))
        .transpose()?;
    with_connection(profile, password, context, |db, workspace| {
        workspace.check_owner(&object.owner)?;
        let current = snapshot(db, object.clone())?;
        if replacement.is_some() && current.source.sql != original {
            return Err("A definição no Oracle mudou desde a abertura desta aba. Salve uma cópia do rascunho, feche a aba e reabra o objeto para comparar as versões.".into());
        }
        execute_one(db, "ROLLBACK")?;
        let applied = match replacement {
            Some(statement) => execute_one(db, &statement),
            None => recompile_stored(db, object),
        };
        if let Err(error) = applied {
            // ORA-24344 is a completed DDL with compiler diagnostics (SUCCESS_WITH_INFO).
            let compilation_warning = match &error {
                Failure::Driver(e) => e.db_error_code() == Some(24344),
                Failure::Oci(e) => e.oci_code() == Some(24344),
                _ => false,
            };
            if !compilation_warning {
                return Err(error);
            }
        }
        // Some Oracle calls open a transaction even when the DDL itself committed.
        execute_one(db, "COMMIT")?;
        snapshot(db, object.clone()).map_err(|e| {
            format!("O comando de compilação foi enviado. Não foi possível reler o resultado do Oracle. {e}").into()
        })
    }).map_err(|e| e.to_string())
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn recompile_stored(db: Dictionary<'_>, object: &Object) -> Result<()> {
    let (kind, suffix) = match object.kind.as_str() {
        "PROCEDURE" | "FUNCTION" | "TRIGGER" => (object.kind.as_str(), " REUSE SETTINGS"),
        "PACKAGE" => ("PACKAGE", " SPECIFICATION REUSE SETTINGS"),
        "TYPE" => ("TYPE", " SPECIFICATION REUSE SETTINGS"),
        "PACKAGE BODY" => ("PACKAGE", " BODY REUSE SETTINGS"),
        "TYPE BODY" => ("TYPE", " BODY REUSE SETTINGS"),
        "VIEW" | "MATERIALIZED VIEW" => (object.kind.as_str(), ""),
        _ => return validate(db, object.id),
    };
    execute_one(
        db,
        &format!(
            "ALTER {kind} {}.{} COMPILE{suffix}",
            quote(&object.owner),
            quote(&object.name)
        ),
    )
}

fn replacement<'a>(object: &Object, text: &'a str) -> std::result::Result<Cow<'a, str>, String> {
    if !supports_definition_edit(&object.kind) {
        return Err(format!(
            "O tipo {} permite recompilar a definição armazenada sem editar o DDL.",
            object.kind
        ));
    }
    let commands = checked_statements(text)?;
    let &[sql] = commands.as_slice() else {
        return Err("A aba do objeto aceita uma única definição CREATE OR REPLACE.".into());
    };
    // Keep an offset for qualifying an unqualified object through its tab's owner.
    // The qualified statement also works after ALTER SESSION SET CURRENT_SCHEMA.
    let mut offset = 0;
    let mut parts = tokens(sql)
        .filter_map(|(k, t)| {
            let start = offset;
            offset += t.len();
            (!matches!(k, Kind::Space | Kind::Comment)).then_some((start, k, t))
        })
        .peekable();
    for word in ["CREATE", "OR", "REPLACE"] {
        if !parts
            .next()
            .is_some_and(|(_, k, t)| k == Kind::Word && t.eq_ignore_ascii_case(word))
        {
            return Err(
                "Para aplicar alterações, mantenha CREATE OR REPLACE e o objeto desta aba.".into(),
            );
        }
    }
    while parts
        .next_if(|(_, kind, text)| {
            *kind == Kind::Word
                && ["EDITIONABLE", "NONEDITIONABLE", "FORCE", "NO", "EDITIONING"]
                    .iter()
                    .any(|w| text.eq_ignore_ascii_case(w))
        })
        .is_some()
    {}
    let public = parts
        .next_if(|(_, k, t)| *k == Kind::Word && t.eq_ignore_ascii_case("PUBLIC"))
        .is_some();
    if public && (object.owner != "PUBLIC" || object.kind != "SYNONYM") {
        return Err(
            "A definição aponta para um objeto público diferente do objeto desta aba.".into(),
        );
    }
    let start = parts.next().ok_or("Definição Oracle incompleta.")?.0;
    if let Some(at) = owner_insertion(&sql[start..], object).map_err(|e| e.to_string())?
        && !public
    {
        let mut qualified = sql.to_owned();
        qualified.insert_str(start + at, &format!("{}.", quote(&object.owner)));
        return Ok(Cow::Owned(qualified));
    }
    Ok(Cow::Borrowed(sql))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_stays_bound_to_exact_quoted_owner_name_and_unit_type() {
        let object = Object {
            owner: "Demo".into(),
            kind: "PACKAGE BODY".into(),
            name: "F\"x".into(),
            id: 12,
        };
        let body = "PACKAGE BODY \"F\"\"x\" AS PROCEDURE p IS BEGIN NULL; END; END;";
        let sql = format!("CREATE OR REPLACE /*schema*/ NONEDITIONABLE {body}\n/");
        let statement = replacement(&object, &sql).unwrap();
        assert_eq!(
            statement,
            format!(
                "CREATE OR REPLACE /*schema*/ NONEDITIONABLE {}",
                body.replace("BODY ", "BODY \"Demo\".")
            )
        );
        for sql in [
            statement.replace("\"Demo\"", "demo"),
            statement.replace("PACKAGE BODY", "PACKAGE"),
            statement.replace("OR REPLACE", ""),
            statement.replace("\"F\"\"x\"", "\"F\""),
            format!("{statement}\n/\nDROP PACKAGE P"),
            "CREATE OR REPLACE PACKAGE BODY \"".into(),
        ] {
            assert!(replacement(&object, &sql).is_err(), "{sql}");
        }
    }
}
