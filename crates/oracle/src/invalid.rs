//! Invalid-object maintenance runs on a fresh connection. Oracle compilation
//! can commit implicitly and must never run in the editor's transaction.
use crate::{ClientConfig, Result, dictionary::Dictionary, legacy};
use database::{
    Engine, Profile,
    oracle_sql::{Kind, tokens},
};
use std::collections::HashMap;

mod editor;
pub use editor::{compile_definition, supports_definition_edit};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Object {
    pub owner: String,
    pub name: String,
    pub kind: String,
    pub id: i64,
}

impl Object {
    pub fn object_kind(&self) -> Option<database::ObjectKind> {
        match self.kind.as_str() {
            "TYPE BODY" => Some(database::ObjectKind::DataType),
            kind => crate::catalog::kind(kind),
        }
    }

    pub fn from_catalog(owner: &str, object: &database::DbObject) -> Self {
        Self {
            owner: owner.to_owned(),
            name: object.name.clone(),
            kind: crate::catalog::oracle_type(object.kind).to_owned(),
            id: i64::from(object.oid),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    /// One-based editor coordinates. Zero denotes an unavailable position.
    pub line: usize,
    pub column: usize,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Source {
    pub object: Object,
    pub sql: String,
    pub errors: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct Compiled {
    pub source: Source,
    pub valid: bool,
}

#[derive(Debug, Clone)]
pub enum Request {
    List,
    Recompile(Vec<Object>),
    Source(Object),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileStatus {
    Running,
    Valid,
    Invalid(String),
    Unavailable(String),
}

#[derive(Debug)]
pub enum Output {
    Listed(Vec<Object>),
    Recompiled {
        remaining: Vec<Object>,
        messages: Vec<String>,
    },
    Source(Source),
}

/// Synchronous worker entry point shared by native Oracle and Instant Client.
pub fn run(
    profile: &Profile,
    password: &str,
    context: Option<database::OracleContext>,
    request: Request,
) -> std::result::Result<Output, String> {
    run_with_progress(profile, password, context, request, |_, _| {})
}

pub fn read_definition(
    profile: &Profile,
    password: &str,
    context: Option<database::OracleContext>,
    object: Object,
) -> std::result::Result<Source, String> {
    with_connection(profile, password, context, |db, workspace| {
        workspace.check_owner(&object.owner)?;
        Ok(snapshot(db, object)?.source)
    })
    .map_err(|error| error.to_string())
}

/// Reports each validation attempt and its observed dictionary status in request order.
pub fn run_with_progress(
    profile: &Profile,
    password: &str,
    context: Option<database::OracleContext>,
    request: Request,
    progress: impl FnMut(i64, CompileStatus),
) -> std::result::Result<Output, String> {
    with_connection(profile, password, context, |db, workspace| match request {
        Request::List => Ok(Output::Listed(list(db, workspace)?)),
        Request::Recompile(objects) => recompile(db, workspace, &objects, progress),
        Request::Source(object) => {
            workspace.check_owner(&object.owner)?;
            Ok(Output::Source(snapshot(db, object)?.source))
        }
    })
    .map_err(|err| err.to_string())
}

fn with_connection<T>(
    profile: &Profile,
    password: &str,
    context: Option<database::OracleContext>,
    work: impl FnOnce(Dictionary<'_>, &database::WorkspaceContext) -> Result<T>,
) -> Result<T> {
    if profile.engine != Engine::Oracle {
        return Err("A lista de objetos inválidos requer uma conexão Oracle.".into());
    }
    let (native, oci);
    let db = if profile.oracle_legacy {
        oci = legacy::connect(profile, password, false)?;
        oci.set_module("DBear - Objetos invalidos")?;
        Dictionary::Oci(&oci)
    } else {
        native = ClientConfig::new(profile, password)?.login(false)?;
        native.set_module("DBear - Objetos invalidos")?;
        Dictionary::Native(&native)
    };
    let workspace = crate::context::workspace(db, profile)?;
    if let Some(expected) = &context {
        workspace.check_owner(&expected.schema)?;
    }
    crate::Operation {
        context,
        ..Default::default()
    }
    .configure_catalog(db, &mut false)?;
    work(db, &workspace)
}

/// The driver receives a single Oracle statement; it never expands a script.
fn execute_one(db: Dictionary<'_>, sql: &str) -> Result<()> {
    match db {
        Dictionary::Native(c) => {
            c.execute(sql, &[])?;
        }
        Dictionary::Oci(c) => {
            c.execute(sql, &[])?;
        }
    }
    Ok(())
}

fn list(db: Dictionary<'_>, workspace: &database::WorkspaceContext) -> Result<Vec<Object>> {
    let sql = if workspace.schema == workspace.user {
        "SELECT USER, object_name, object_type, object_id FROM sys.user_objects
         WHERE USER = :1 AND status = 'INVALID' ORDER BY object_name, object_type"
    } else {
        "SELECT owner, object_name, object_type, object_id FROM sys.all_objects
         WHERE owner = :1 AND status = 'INVALID' ORDER BY object_name, object_type"
    };
    db.query_rows(sql, &[&workspace.schema], Some(128))?
        .map(|row| {
            let row = row?;
            Ok(Object {
                owner: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                id: row.get(3)?,
            })
        })
        .collect()
}

fn recompile(
    db: Dictionary<'_>,
    workspace: &database::WorkspaceContext,
    objects: &[Object],
    mut progress: impl FnMut(i64, CompileStatus),
) -> Result<Output> {
    for obj in objects {
        workspace.check_owner(&obj.owner)?;
    }
    let mut outcomes = HashMap::new();
    let mut previous = usize::MAX;
    let remaining = loop {
        let rows = list(db, workspace)?;
        let invalid: HashMap<_, _> = rows.iter().map(|obj| (obj.id, obj)).collect();
        let is_invalid = |obj: &Object| invalid.get(&obj.id) == Some(&obj);
        let count = objects.iter().filter(|obj| is_invalid(obj)).count();
        // An earlier attempt can become valid when a later dependency compiles.
        // Keep retrying only while the number of requested invalid objects falls.
        let another_pass = count > 0 && count < previous;
        for obj in objects {
            let invalid_now = is_invalid(obj);
            let error = if another_pass && invalid_now {
                progress(obj.id, CompileStatus::Running);
                validate(db, obj.id).err()
            } else if outcomes
                .get(&obj.id)
                .is_some_and(|last| matches!(last, CompileStatus::Invalid(_)) == invalid_now)
            {
                continue;
            } else {
                None
            };
            let status = compile_status(db, obj, error)?;
            outcomes.insert(obj.id, status.clone());
            progress(obj.id, status);
        }
        if !another_pass {
            break rows;
        }
        previous = count;
    };
    let messages = objects
        .iter()
        .filter_map(|obj| match outcomes.get(&obj.id)? {
            CompileStatus::Invalid(reason) | CompileStatus::Unavailable(reason) => Some(format!(
                "{} · {}.{} — {reason}",
                obj.kind, obj.owner, obj.name
            )),
            _ => None,
        })
        .collect();
    Ok(Output::Recompiled {
        remaining,
        messages,
    })
}

fn validate(db: Dictionary<'_>, id: i64) -> Result<()> {
    const VALIDATE: &str = "BEGIN SYS.DBMS_UTILITY.VALIDATE(:1); END;";
    match db {
        Dictionary::Native(c) => {
            c.execute(VALIDATE, &[&id])?;
        }
        Dictionary::Oci(c) => {
            c.execute(VALIDATE, &[&id])?;
        }
    }
    Ok(())
}

fn compile_status(
    db: Dictionary<'_>,
    obj: &Object,
    error: Option<crate::Failure>,
) -> Result<CompileStatus> {
    // VALIDATE may succeed even when compilation failed. Absence from the
    // invalid list alone cannot distinguish VALID from a dropped/replaced object.
    let row = db
        .query(
            "SELECT status FROM sys.all_objects WHERE object_id=TO_NUMBER(:1)
         AND owner=:2 AND object_name=:3 AND object_type=:4",
            &[&obj.id.to_string(), &obj.owner, &obj.name, &obj.kind],
        )?
        .next()
        .transpose()?;
    let Some(row) = row else {
        return Ok(CompileStatus::Unavailable(
            "O objeto foi removido, substituído ou ficou inacessível.".into(),
        ));
    };
    let status: String = row.get(0)?;
    match status.as_str() {
        "VALID" => Ok(CompileStatus::Valid),
        "INVALID" => {
            let reason = if let Some(error) = error {
                error.to_string()
            } else {
                db.query(
                    "SELECT text FROM sys.all_errors WHERE owner=:1 AND name=:2 AND type=:3 AND attribute='ERROR' ORDER BY sequence",
                    &[&obj.owner, &obj.name, &obj.kind],
                )?.next().transpose()?.map(|r| r.get(0)).transpose()?
                    .unwrap_or_else(|| "O Oracle não forneceu um erro de compilação.".into())
            };
            Ok(CompileStatus::Invalid(reason))
        }
        _ => Ok(CompileStatus::Unavailable(format!(
            "Estado informado pelo Oracle: {status}."
        ))),
    }
}

fn snapshot(db: Dictionary<'_>, object: Object) -> Result<Compiled> {
    execute_one(db, "SET TRANSACTION READ ONLY")?;
    let key = &[
        object.owner.as_str(),
        object.name.as_str(),
        object.kind.as_str(),
    ];
    let editionable = if db.major()? >= 12 {
        "editionable"
    } else {
        "CAST(NULL AS VARCHAR2(1))"
    };
    let identity_sql = format!(
        "SELECT object_id, {editionable}, status FROM sys.all_objects
        WHERE owner=:1 AND object_name=:2 AND object_type=:3"
    );
    let stale = "O objeto foi removido, substituído ou ficou inacessível. Atualize a lista.";
    let info = db.query(&identity_sql, key)?.next().ok_or(stale)??;
    if info.get::<i64>(0)? != object.id {
        return Err(stale.into());
    }
    let stored_unit = matches!(
        object.kind.as_str(),
        "PROCEDURE" | "FUNCTION" | "PACKAGE" | "PACKAGE BODY" | "TYPE" | "TYPE BODY" | "TRIGGER"
    );
    let mut origin = None;
    let mut insertions = Vec::new();
    let sql = if stored_unit {
        let mut text = db.unit_text(&object.owner, &object.name, &object.kind)?;
        // ALL_ERRORS counts trigger lines from TRIGGER_BODY. The compiler
        // counts other PL/SQL units from the first row of ALL_SOURCE.
        origin = if object.kind == "TRIGGER" {
            let trigger = db
                .query(
                    "SELECT status, trigger_body FROM sys.all_triggers WHERE owner=:1 AND trigger_name=:2",
                    &key[..2],
                )?
                .next()
                .ok_or(stale)??;
            let body = trigger
                .get::<Option<String>>(1)?
                .unwrap_or_default()
                .replace("\r\n", "\n");
            let start = (!body.trim_end().is_empty())
                .then(|| text.rfind(body.trim_end()))
                .flatten();
            let origin = start.map(|at| position(&text[..at]));
            if trigger.get::<String>(0)? == "DISABLED" {
                let start = start.ok_or("Não foi possível localizar o corpo para preservar o estado desabilitado da trigger.")?;
                // Oracle omits DISABLE from ALL_SOURCE. It precedes WHEN, or
                // the body if the trigger has no WHEN clause.
                let at = tokens(&text[..start])
                    .take_while(|(k, t)| *k != Kind::Word || !t.eq_ignore_ascii_case("WHEN"))
                    .map(|(_, t)| t.len())
                    .sum();
                insertions.push((position(&text[..at]), "DISABLE ".len()));
                text.insert_str(at, "DISABLE ");
            }
            origin
        } else {
            Some((0, 0))
        };
        // Qualify the stored unit even when the profile's default schema is
        // different. Keep its original spelling, whitespace and line numbers.
        if let Some(at) = owner_insertion(&text, &object)? {
            let owner = format!("\"{}\".", object.owner.replace('"', "\"\""));
            insertions.push((position(&text[..at]), owner.chars().count()));
            text.insert_str(at, &owner);
        }
        let edition = match info.get::<Option<String>>(1)?.as_deref() {
            Some("Y") => " EDITIONABLE",
            Some("N") => " NONEDITIONABLE",
            _ => "",
        };
        format!("CREATE OR REPLACE{edition}\n{text}")
    } else {
        let kind = match object.kind.as_str() {
            "MATERIALIZED VIEW" => "MATERIALIZED_VIEW",
            "JAVA SOURCE" => "JAVA_SOURCE",
            kind => kind,
        };
        db.query(
            "SELECT sys.dbms_metadata.get_ddl(:1,:2,:3) FROM sys.dual",
            &[kind, &object.name, &object.owner],
        )?
        .next()
        .ok_or("Definição indisponível para este objeto.")??
        .get(0)?
    };
    let errors = diagnostics(db, &object, origin, &insertions)?;
    Ok(Compiled {
        source: Source {
            object,
            sql,
            errors,
        },
        valid: info.get::<String>(2)? == "VALID",
    })
}

fn position(prefix: &str) -> (usize, usize) {
    (
        prefix.bytes().filter(|b| *b == b'\n').count(),
        prefix
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count(),
    )
}

fn owner_insertion(text: &str, obj: &Object) -> Result<Option<usize>> {
    let mut at = 0;
    let mut parts = tokens(text).filter_map(|(kind, token)| {
        let start = at;
        at += token.len();
        (!matches!(kind, Kind::Space | Kind::Comment)).then_some((start, kind, token))
    });
    let error = "O cabeçalho da fonte não corresponde ao objeto selecionado.";
    for word in obj.kind.split_whitespace() {
        if !parts
            .next()
            .is_some_and(|(_, k, t)| k == Kind::Word && t.eq_ignore_ascii_case(word))
        {
            return Err(error.into());
        }
    }
    let identifier = |part: (usize, Kind, &str)| -> Result<String> {
        match part {
            (_, Kind::Identifier, t) => t
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .map(|s| s.replace("\"\"", "\""))
                .ok_or_else(|| error.into()),
            (_, Kind::Word, t) => Ok(t.to_uppercase()),
            _ => Err(error.into()),
        }
    };
    let part = parts.next().ok_or(error)?;
    let first = identifier(part)?;
    if parts.next().is_some_and(|(_, _, t)| t == ".") {
        if first == obj.owner && identifier(parts.next().ok_or(error)?)? == obj.name {
            return Ok(None);
        }
    } else if first == obj.name {
        return Ok(Some(part.0));
    }
    Err(error.into())
}

fn diagnostics(
    db: Dictionary<'_>,
    obj: &Object,
    origin: Option<(usize, usize)>,
    insertions: &[((usize, usize), usize)],
) -> Result<Vec<Diagnostic>> {
    let (line_offset, char_offset) = origin.unwrap_or_default();
    // POSITION is a byte offset in the database charset. Convert it in
    // Oracle, before measuring characters in the UTF-8 editor buffer.
    let rows = db.query(
        "SELECT e.line, CASE WHEN e.position > 1 AND s.text IS NOT NULL THEN
          NVL(LENGTH(SUBSTRB(SUBSTR(s.text, CASE WHEN e.line=1 THEN TO_NUMBER(:1)+1 ELSE 1 END),1,e.position-1)),0)+1
          ELSE e.position END, e.text
         FROM sys.all_errors e LEFT JOIN sys.all_source s ON s.owner=e.owner AND s.type=e.type
          AND s.name=e.name AND s.line=e.line+TO_NUMBER(:2)
         WHERE e.owner=:3 AND e.name=:4 AND e.type=:5 AND e.attribute='ERROR' ORDER BY e.sequence",
        &[&char_offset.to_string(),&line_offset.to_string(), &obj.owner,&obj.name,&obj.kind],
    )?;
    rows.map(|r| {
        let row = r?;
        let mut line = row.get::<u32>(0)? as usize;
        let mut column = row.get::<u32>(1)? as usize;
        if origin.is_some() && line > 0 {
            if line == 1 && column > 0 {
                column += char_offset;
            }
            line += line_offset;
            column += insertions
                .iter()
                .filter(|((l, c), _)| line == l + 1 && column > *c)
                .map(|(_, width)| width)
                .sum::<usize>();
            line += 1; // CREATE OR REPLACE on its own line.
        } else {
            line = 0;
            column = 0;
        }
        Ok(Diagnostic {
            line,
            column,
            message: row.get(2)?,
        })
    })
    .collect()
}
