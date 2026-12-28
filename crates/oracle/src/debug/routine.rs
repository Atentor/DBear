use crate::{Result, catalog::oracle_type, dictionary::Dictionary};
use database::{
    ObjectKind,
    debug::{Launch, Parameter, Routine, Source, Target},
    oracle_sql::{self, Kind},
};

fn identifier(raw: &str) -> String {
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
    for row in db.query(
        "SELECT text FROM sys.all_source WHERE owner=:1 AND name=:2 AND type=:3 ORDER BY line",
        key,
    )? {
        let line = row?.get::<Option<String>>(0)?.unwrap_or_default();
        text.push_str(line.trim_end_matches(['\r', '\n']));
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
        for row in db.query(
            "SELECT position,argument_name,data_type,in_out
            FROM sys.all_arguments WHERE owner=:1 AND object_id=TO_NUMBER(:2)
            AND data_level=0 AND package_name IS NULL ORDER BY position",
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

// Never interpolate a type name from the catalogue. Complex arguments can
// still be supplied through the explicit, user-reviewed PL/SQL block.
fn declaration(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "NUMBER" | "INTEGER" | "PLS_INTEGER" | "BINARY_INTEGER" | "FLOAT" => "NUMBER",
        "BINARY_DOUBLE" => "BINARY_DOUBLE",
        "BINARY_FLOAT" => "BINARY_FLOAT",
        "VARCHAR2" | "CHAR" => "VARCHAR2(32767)",
        "NVARCHAR2" | "NCHAR" => "NVARCHAR2(16383)",
        "RAW" => "RAW(32767)",
        "DATE" => "DATE",
        "TIMESTAMP" => "TIMESTAMP(9)",
        "BOOLEAN" | "PL/SQL BOOLEAN" => "BOOLEAN",
        _ => return None,
    })
}

pub(super) struct Call {
    pub sql: String,
    pub columns: Vec<String>,
}

pub(super) fn call(target: &Target, routine: &Routine, launch: &Launch) -> Result<Call> {
    if launch.attach {
        return Err("A depuração externa não aceita uma chamada local.".into());
    }
    if routine.parameters.iter().filter(|p| p.input).count() != launch.arguments.len() {
        return Err("Confira os valores dos parâmetros da rotina.".into());
    }
    if routine.invocation.as_deref() != Some("") {
        let statements = oracle_sql::checked_statements(&launch.invocation)?;
        let [block] = statements.as_slice() else {
            return Err("Informe um único bloco PL/SQL.".into());
        };
        let first =
            oracle_sql::tokens(block).find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment));
        if !matches!(first,Some((Kind::Word,w)) if w.eq_ignore_ascii_case("BEGIN")||w.eq_ignore_ascii_case("DECLARE"))
        {
            return Err("Use um bloco PL/SQL iniciado por BEGIN ou DECLARE.".into());
        }
        return Ok(Call {
            sql: block.to_string(),
            columns: Vec::new(),
        });
    }
    let mut columns = Vec::new();
    let mut sql = String::new();
    let mut result = String::new();
    let mut out = String::new();
    let mut args = Vec::new();
    let mut inputs = launch.arguments.iter();
    for (i, param) in routine.parameters.iter().enumerate() {
        let var = format!("v{i}");
        let datatype = declaration(&param.data_type).ok_or("Tipo Oracle não suportado.")?;
        sql.push_str(&format!("  {var} {datatype}"));
        let bind = format!(":arg{i}");
        if param.input {
            let value = inputs.next().and_then(|s| s.as_deref());
            let assign = match datatype {
                "DATE" => format!("TO_DATE({bind},'YYYY-MM-DD HH24:MI:SS')"),
                "TIMESTAMP(9)" => format!("TO_TIMESTAMP({bind},'YYYY-MM-DD HH24:MI:SS.FF')"),
                "BOOLEAN" => {
                    if value.is_some_and(|s| {
                        !s.eq_ignore_ascii_case("true") && !s.eq_ignore_ascii_case("false")
                    }) {
                        return Err(format!("Use TRUE ou FALSE para {}.", param.name).into());
                    }
                    format!("UPPER({bind})='TRUE'")
                }
                "RAW(32767)" => format!("HEXTORAW({bind})"),
                _ => bind,
            };
            sql.push_str(&format!(" := {assign}"));
        }
        sql.push_str(";\n");
        if param.mode == "RETURN" {
            result = format!("{var} := ");
        } else {
            args.push(var.clone())
        }
        if param.mode != "IN" {
            columns.push(param.name.clone());
            let value = match datatype {
                "BOOLEAN" => format!("CASE WHEN {var} THEN 'TRUE' WHEN NOT {var} THEN 'FALSE' END"),
                "DATE" => format!("TO_CHAR({var},'YYYY-MM-DD HH24:MI:SS')"),
                "TIMESTAMP(9)" => format!("TO_CHAR({var},'YYYY-MM-DD HH24:MI:SS.FF9')"),
                "RAW(32767)" => format!("RAWTOHEX({var})"),
                _ => var,
            };
            out.push_str(&format!("  :out{i} := {value};\n"));
        }
    }
    let name = format!(
        "{}.{}",
        identifier(&target.schema),
        identifier(&target.name)
    );
    if !sql.is_empty() {
        sql.insert_str(0, "DECLARE\n");
    }
    sql.push_str(&format!(
        "BEGIN\n  {result}{name}({});\n{out}END;",
        args.join(",")
    ));
    Ok(Call { sql, columns })
}
