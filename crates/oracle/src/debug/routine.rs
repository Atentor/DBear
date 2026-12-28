use crate::{Result, catalog::oracle_type, dictionary::Dictionary};
use database::{
    ObjectKind,
    debug::{Parameter, Routine, Source, Target},
};

use super::invocation::declaration;

pub(super) fn identifier(raw: &str) -> String {
    format!("\"{}\"", raw.replace('"', "\"\""))
}

pub(super) fn source(
    db: Dictionary<'_>,
    owner: &str,
    name: &str,
    kind: &str,
    require_debug: bool,
) -> Result<Source> {
    let key = &[owner, name, kind];
    let info = db
        .query(
            "SELECT o.object_id, o.status, s.plsql_debug, s.plsql_code_type
        FROM sys.all_objects o LEFT JOIN sys.all_plsql_object_settings s
        ON s.owner=o.owner AND s.name=o.object_name AND s.type=o.object_type
        WHERE o.owner=:1 AND o.object_name=:2 AND o.object_type=:3",
            key,
        )?
        .next()
        .ok_or("Rotina inexistente ou inacessível. Atualize o Explorador.")??;
    let title = format!("{owner}.{name}");
    if require_debug
        && (info.get::<String>(1)? != "VALID"
            || info.get::<Option<String>>(2)?.as_deref() != Some("TRUE")
            || info.get::<Option<String>>(3)?.as_deref() != Some("INTERPRETED"))
    {
        return Err(format!("Compile {title} com DEBUG em modo INTERPRETED e confira o status VALID. O DBear não recompila objetos automaticamente.").into());
    }
    let mut text = String::new();
    for (i, row) in db.query(
        "SELECT line,text FROM sys.all_source WHERE owner=:1 AND name=:2 AND type=:3 ORDER BY line",
        key,
    )?.enumerate() {
        let row = row?;
        let number = row.get::<u32>(0)? as usize;
        let line = row.get::<Option<String>>(1)?.unwrap_or_default();
        let line = line.trim_end_matches(['\r', '\n']);
        if number != i + 1 || line.contains('\n') {
            return Err(format!("Numeração inconsistente em ALL_SOURCE para {title}, linha {number}.").into());
        }
        text.push_str(line);
        text.push('\n');
        if text.len() > 8 * 1024 * 1024 {
            return Err("O código da rotina excede 8 MiB.".into());
        }
    }
    if text.is_empty()
        || text
            .lines()
            .next()
            .is_some_and(|line| line.trim_end().to_ascii_lowercase().ends_with(" wrapped"))
    {
        return Err(format!("Código de {title} protegido ou indisponível.").into());
    }
    Ok(Source {
        oid: info.get(0)?,
        title,
        text,
    })
}

pub(super) fn inspect(db: Dictionary<'_>, target: &Target) -> Result<Routine> {
    use ObjectKind::*;
    if !matches!(target.kind, Function | Procedure | PackageBody | Trigger) {
        return Err("Selecione uma função, procedure, package body ou trigger Oracle.".into());
    }
    let kind = oracle_type(target.kind);
    let source = source(db, &target.schema, &target.name, kind, true)?;
    if source.oid != target.oid {
        return Err("O objeto Oracle foi recriado. Atualize o Explorador.".into());
    }
    let mut parameters = Vec::new();
    let mut custom = matches!(target.kind, PackageBody | Trigger);
    if !custom {
        let defaulted = if db.major()? >= 11 {
            "defaulted"
        } else {
            "'N'"
        };
        for row in db.query(
            &format!(
                "SELECT position,argument_name,data_type,in_out,{defaulted}
            FROM sys.all_arguments WHERE owner=:1 AND object_id=TO_NUMBER(:2)
            AND data_level=0 AND package_name IS NULL
            AND (argument_name IS NOT NULL OR data_type IS NOT NULL) ORDER BY position"
            ),
            &[&target.schema, &target.oid.to_string()],
        )? {
            let row = row?;
            let pos: i32 = row.get(0)?;
            let mode = if pos == 0 {
                "RETURN".to_owned()
            } else {
                row.get(3)?
            };
            let name = row.get::<Option<String>>(1)?.unwrap_or_else(|| {
                if pos == 0 {
                    "Retorno".into()
                } else {
                    format!("P{pos}")
                }
            });
            let data_type = row.get::<Option<String>>(2)?.unwrap_or_default();
            custom |= declaration(&data_type).is_none();
            parameters.push(Parameter {
                name,
                data_type,
                input: mode.starts_with("IN"),
                defaulted: mode == "IN" && row.get::<Option<String>>(4)?.as_deref() == Some("Y"),
                mode,
            });
        }
        custom |= target.kind == Function && parameters.first().is_none_or(|p| p.mode != "RETURN");
    }
    let mut diagnostic = "Oracle · DBMS_DEBUG · sessão dedicada. COMMIT interno, transação autônoma ou DDL podem efetivar alterações mesmo com rollback.".to_owned();
    let invocation = if custom {
        parameters.clear();
        diagnostic.push_str(" Informe um bloco PL/SQL que chame a rotina ou dispare o trigger.");
        "BEGIN\n  -- Informe a chamada de teste aqui.\nEND;".to_owned()
    } else {
        if parameters
            .iter()
            .any(|p| p.input && matches!(p.data_type.as_str(), "DATE" | "TIMESTAMP"))
        {
            diagnostic.push_str(" Datas no formato AAAA-MM-DD HH:MM:SS.");
        }
        String::new()
    };
    Ok(Routine {
        source,
        parameters,
        invocation: Some(invocation),
        diagnostic,
        can_attach: true,
    })
}
