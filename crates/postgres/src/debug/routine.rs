//! Resolve and bind exactly the overload selected in the explorer. The target
//! keeps the profile's normal search_path. Every generated cast is qualified.
use super::*;
use crate::grid_save::{Param, quote};
use bytes::BytesMut;
use database::{
    ObjectKind,
    debug::{ArgumentValue, Parameter, Routine, Source},
};
use futures_util::TryStreamExt;
use tokio_postgres::types::{FromSql, IsNull, ToSql, Type, to_sql_checked};

pub(super) struct Plan {
    pub routine: Routine,
    pub api: String,
    pub call: String,
    pub version: String,
}

fn safe_version(version: &str) -> bool {
    let mut numbers = version.split('.').map(str::parse::<u32>);
    matches!(
        (numbers.next(), numbers.next()),
        (Some(Ok(1)), Some(Ok(2..)))
    )
}

#[test]
fn extension_version_requires_the_hardened_api() {
    for version in ["1.0", "1.1", "1.1.5", "unknown", "1.2beta"] {
        assert!(!safe_version(version));
    }
    for version in ["1.2", "1.3", "1.10"] {
        assert!(safe_version(version));
    }
}

async fn extension(client: &Client) -> Result<String, String> {
    let row = client.query_opt(
        "SELECT pg_catalog.quote_ident(n.nspname), e.extversion,
                (SELECT setting FROM pg_catalog.pg_settings WHERE name='shared_preload_libraries'),
                pg_catalog.has_schema_privilege(n.oid, 'USAGE')
         FROM pg_catalog.pg_extension e
         JOIN pg_catalog.pg_namespace n ON n.oid=e.extnamespace WHERE e.extname='pldbgapi'",
        &[]).await.map_err(describe)?
        .ok_or("Instale pldebugger 1.11 ou posterior no servidor, inclua plugin_debugger em shared_preload_libraries, reinicie o PostgreSQL e crie a extensão pldbgapi neste banco.")?;
    let schema = row.get::<_, String>(0);
    if !safe_version(row.get(1)) {
        return Err("A depuração requer pldbgapi 1.2 ou posterior. Atualize pldebugger para 1.11 ou posterior, reinicie o servidor e execute ALTER EXTENSION pldbgapi UPDATE neste banco.".into());
    }
    // Roles without pg_read_all_settings may not see the row at all.
    if let Some(value) = row.get::<_, Option<&str>>(2)
        && !value.split(',').any(|lib| {
            let file = lib
                .trim()
                .trim_matches('"')
                .rsplit('/')
                .next()
                .unwrap_or("");
            matches!(
                file,
                "plugin_debugger" | "plugin_debugger.so" | "plugin_debugger.dll"
            )
        })
    {
        return Err("Inclua plugin_debugger em shared_preload_libraries preservando as demais bibliotecas e reinicie o PostgreSQL.".into());
    }
    if !row.get::<_, bool>(3) {
        return Err(format!(
            "É necessário USAGE no esquema {schema} de pldbgapi."
        ));
    }
    // Discover actual extension members and privileges *before* running the
    // user's code. In particular, never let an owner wait inside the plugin
    // if their proxy would not be allowed to attach or stop execution.
    let denied = client
        .query(
            "SELECT p.proname FROM pg_catalog.pg_extension e
         JOIN pg_catalog.pg_depend d ON d.refclassid='pg_catalog.pg_extension'::regclass
             AND d.refobjid=e.oid AND d.deptype='e' AND d.classid='pg_catalog.pg_proc'::regclass
         JOIN pg_catalog.pg_proc p ON p.oid=d.objid
         WHERE e.extname='pldbgapi' AND p.proname IN (
             'pldbg_oid_debug','pldbg_attach_to_port','pldbg_wait_for_breakpoint',
             'pldbg_continue','pldbg_step_into','pldbg_step_over','pldbg_select_frame',
             'pldbg_get_variables','pldbg_get_source','pldbg_get_stack','pldbg_abort_target',
             'pldbg_set_breakpoint','pldbg_drop_breakpoint')
           AND NOT pg_catalog.has_function_privilege(p.oid,'EXECUTE')
         ORDER BY p.proname",
            &[],
        )
        .await
        .map_err(describe)?;
    if !denied.is_empty() {
        let missing = denied
            .iter()
            .map(|r| r.get::<_, &str>(0))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Solicite EXECUTE nas funções de pldbgapi do esquema {schema}. Faltam {missing}."
        ));
    }
    Ok(schema)
}

pub(super) async fn inspect(client: &Client, target: &Target) -> Result<Plan, String> {
    let row = client.query_opt(
        "SELECT p.xmin::text, p.proname, n.nspname, p.prokind::text, l.lanname, p.prosrc,
                pg_catalog.pg_get_function_identity_arguments(p.oid),
                p.prorettype IN ('pg_catalog.trigger'::regtype, 'pg_catalog.event_trigger'::regtype),
                r.rolsuper, p.proowner = r.oid, pg_catalog.has_function_privilege(p.oid,'EXECUTE'),
                p.proisstrict, pg_catalog.has_schema_privilege(n.oid,'USAGE')
         FROM pg_catalog.pg_proc p
         JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
         JOIN pg_catalog.pg_language l ON l.oid=p.prolang
         JOIN pg_catalog.pg_roles r ON r.rolname=current_user WHERE p.oid=$1",
        &[&target.oid]).await.map_err(describe)?
        .ok_or("Rotina não encontrada. Atualize o Explorador.")?;
    let procedure = target.kind == ObjectKind::Procedure;
    if !matches!(target.kind, ObjectKind::Function | ObjectKind::Procedure)
        || row.get::<_, &str>(1) != target.name
        || row.get::<_, &str>(2) != target.schema
        || row.get::<_, &str>(3) != if procedure { "p" } else { "f" }
    {
        return Err(
            "A identidade da rotina mudou. Atualize o Explorador e reabra a depuração.".into(),
        );
    }
    if row.get::<_, &str>(4) != "plpgsql" {
        return Err("O depurador PostgreSQL aceita apenas rotinas LANGUAGE plpgsql.".into());
    }
    let api = extension(client).await?;
    let can_attach = row.get::<_, bool>(8);
    if !can_attach && !row.get::<_, bool>(9) {
        return Err(
            "Para depurar esta rotina, conecte-se como proprietário da rotina ou superusuário."
                .into(),
        );
    }
    if !row.get::<_, bool>(10) || !row.get::<_, bool>(12) {
        return Err("Verifique EXECUTE na rotina e USAGE no esquema.".into());
    }
    let arguments = client.query(
        "SELECT p.proargnames[a.pos], coalesce(p.proargmodes[a.pos]::text,'i'),
                pg_catalog.format_type(t.oid,NULL), pg_catalog.format('%I.%I', ns.nspname, t.typname),
                t.typtype = 'p'
         FROM pg_catalog.pg_proc p
         CROSS JOIN LATERAL pg_catalog.unnest(coalesce(p.proallargtypes,p.proargtypes::oid[]))
             WITH ORDINALITY a(type_oid,pos)
         JOIN pg_catalog.pg_type t ON t.oid=a.type_oid
         JOIN pg_catalog.pg_namespace ns ON ns.oid=t.typnamespace
         WHERE p.oid=$1 ORDER BY a.pos",
        &[&target.oid]).await.map_err(describe)?;
    let mut parameters = vec![];
    let mut args = vec![];
    let mut bind = 0;
    let mut polymorphic = false;
    for (index, arg) in arguments.iter().enumerate() {
        let mode = match arg.get::<_, &str>(1) {
            "b" => "INOUT",
            "v" => "VARIADIC",
            "o" | "t" => "OUT",
            _ => "IN",
        };
        let input = mode != "OUT";
        parameters.push(Parameter {
            name: arg
                .get::<_, Option<String>>(0)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("${}", index + 1)),
            mode: mode.to_owned(),
            data_type: arg.get(2),
            input,
            defaulted: false,
        });
        let cast: &str = arg.get(3);
        if input {
            bind += 1;
            polymorphic |= arg.get::<_, bool>(4);
            let prefix = if mode == "VARIADIC" { "VARIADIC " } else { "" };
            args.push(format!("{prefix}${bind}::{cast}"));
        } else if procedure {
            // PostgreSQL CALL requires placeholders for OUT arguments.
            args.push(format!("NULL::{cast}"));
        }
    }
    let qualified = format!("{}.{}", quote(&target.schema), quote(&target.name));
    let title = format!("{qualified}({})", row.get::<_, &str>(6));
    let expression = format!("{qualified}({})", args.join(", "));
    let call = if procedure {
        format!("CALL {expression}")
    } else {
        format!("SELECT ({expression})::pg_catalog.text AS resultado")
    };
    let trigger = row.get::<_, bool>(7);
    let direct = !trigger && !polymorphic;
    let diagnostic = if trigger {
        "Função de trigger. Aguarde uma chamada externa e execute o evento correspondente em outra sessão."
    } else if polymorphic {
        "Argumentos polimórficos. Aguarde uma chamada externa com os tipos concretos."
    } else if row.get::<_, bool>(11) {
        "Rotina STRICT. Uma entrada NULL impede a execução do corpo."
    } else {
        "Informe os valores no formato de entrada do PostgreSQL, sem expressões SQL."
    };
    if !direct && !can_attach {
        return Err(format!(
            "{diagnostic} A espera externa exige um superusuário do PostgreSQL."
        ));
    }
    Ok(Plan {
        version: row.get(0),
        api,
        call,
        routine: Routine {
            source: Source {
                oid: target.oid,
                title,
                text: row.get(5),
            },
            parameters,
            invocation: direct.then(String::new),
            can_attach,
            diagnostic: diagnostic.into(),
            ..Default::default()
        },
    })
}

pub(super) async fn verify(client: &Client, plan: &Plan) -> Result<(), String> {
    let row = client
        .query_opt(
            "SELECT 1 FROM pg_catalog.pg_proc WHERE oid=$1 AND xmin::text=$2",
            &[&plan.routine.source.oid, &plan.version],
        )
        .await
        .map_err(describe)?;
    if row.is_none() || extension(client).await? != plan.api {
        return Err("A rotina ou a extensão mudou. Reabra a depuração.".into());
    }
    Ok(())
}

/// CALL returns native binary OUT columns and cannot be wrapped in SELECT.
/// Ask PostgreSQL to render the returned value using the original type OID.
struct Binary<'a>(&'a [u8]);

impl std::fmt::Debug for Binary<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OUT")
    }
}
impl<'a> FromSql<'a> for Binary<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw))
    }
    fn accepts(_: &Type) -> bool {
        true
    }
}
impl ToSql for Binary<'_> {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        out.extend_from_slice(self.0);
        Ok(IsNull::No)
    }
    fn accepts(_: &Type) -> bool {
        true
    }
    to_sql_checked!();
}

pub(super) async fn execute(
    client: &Client,
    stmt: &tokio_postgres::Statement,
    launch: &Launch,
) -> Result<Output, String> {
    let params: Vec<_> = launch
        .arguments
        .iter()
        .map(|v| match v {
            ArgumentValue::Literal(value) => Ok(Param(Some(value.as_str()))),
            ArgumentValue::Null => Ok(Param(None)),
            _ => Err("Informe um valor literal ou NULL para o PostgreSQL."),
        })
        .collect::<Result<_, _>>()?;
    let stream = client
        .query_raw(stmt, params.iter())
        .await
        .map_err(describe)?;
    tokio::pin!(stream);
    let mut output = Output {
        columns: stmt.columns().iter().map(|c| c.name().to_owned()).collect(),
        ..Default::default()
    };
    let mut size = 0;
    let mut count = 0;
    while let Some(row) = stream.try_next().await.map_err(describe)? {
        count += 1;
        if count > database::MAX_ROWS || size >= 1024 * 1024 {
            continue;
        }
        let mut values = Vec::new();
        for (i, column) in row.columns().iter().enumerate() {
            let mut value: Option<String> = if *column.type_() == Type::TEXT {
                row.try_get(i).map_err(describe)?
            } else if let Some(raw) = row.try_get::<_, Option<Binary<'_>>>(i).map_err(describe)? {
                client
                    .query_typed_one(
                        "SELECT $1::pg_catalog.text",
                        &[(&raw, column.type_().clone())],
                    )
                    .await
                    .map_err(describe)?
                    .try_get(0)
                    .map_err(describe)?
            } else {
                None
            };
            if let Some(text) = value.as_mut() {
                if text.len() > 65536 {
                    text.truncate(text.floor_char_boundary(65536));
                    text.push('…');
                }
                size += text.len();
            }
            values.push(value);
        }
        output.rows.push(values);
    }
    output.summary = if launch.rollback {
        "Execução concluída. Transação revertida (ROLLBACK)."
    } else {
        "Execução concluída em autocommit."
    }
    .into();
    if count > output.rows.len() {
        output.summary.push_str(&format!(
            " Exibindo {} de {count} linhas.",
            output.rows.len()
        ));
    }
    Ok(output)
}
