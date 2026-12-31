//! Build editable blocks from the exact overload's public argument metadata.
use super::*;
use std::collections::BTreeMap;

struct Arg {
    pos: i32,
    name: String,
    ty: String,
    mode: String,
}

fn ty(
    kind: &str,
    owner: Option<String>,
    name: Option<String>,
    sub: Option<String>,
) -> Option<String> {
    if let Some(v) = declaration(kind) {
        return Some(v.to_owned());
    }
    match kind {
        "REF CURSOR" | "SYS_REFCURSOR" => Some("SYS_REFCURSOR".to_owned()),
        "CLOB"
        | "NCLOB"
        | "BLOB"
        | "BFILE"
        | "TIMESTAMP WITH TIME ZONE"
        | "TIMESTAMP WITH LOCAL TIME ZONE" => Some(kind.to_owned()),
        _ => {
            let mut full = format!("{}.{}", identifier(&owner?), identifier(&name?));
            if let Some(sub) = sub {
                full.push('.');
                full.push_str(&identifier(&sub));
            }
            Some(full)
        }
    }
}

pub(super) fn load(db: Dictionary<'_>, target: &Target) -> Result<Vec<(String, String)>> {
    let package = target.kind == ObjectKind::PackageBody;
    let kind = if package {
        "PACKAGE"
    } else {
        oracle_type(target.kind)
    };
    let rows = db.query(
        "SELECT p.procedure_name,p.subprogram_id,p.overload,a.position,a.argument_name,a.data_type,
                a.in_out,a.type_owner,a.type_name,a.type_subname
         FROM sys.all_procedures p
         LEFT JOIN sys.all_arguments a ON a.owner=p.owner AND a.object_id=p.object_id
               AND a.subprogram_id=p.subprogram_id AND a.data_level=0
         WHERE p.owner=:1 AND p.object_name=:2 AND p.object_type=:3
               AND (p.procedure_name IS NOT NULL OR p.object_type <> 'PACKAGE')
         ORDER BY p.subprogram_id,a.position",
        &[&target.schema, &target.name, kind],
    )?;
    let mut groups = BTreeMap::new();
    for row in rows {
        let row = row?;
        let key = (
            row.get::<Option<String>>(0)?,
            row.get::<i32>(1)?,
            row.get::<Option<String>>(2)?,
        );
        let params = groups.entry(key).or_insert_with(|| Some(Vec::new()));
        let Some(pos) = row.get::<Option<i32>>(3)? else {
            continue;
        };
        let Some(kind) = row.get::<Option<String>>(5)? else {
            continue;
        };
        let Some(ty) = ty(&kind, row.get(7)?, row.get(8)?, row.get(9)?) else {
            *params = None;
            continue;
        };
        if let Some(args) = params {
            args.push(Arg {
                pos,
                name: row.get::<Option<String>>(4)?.unwrap_or_default(),
                ty,
                mode: row.get::<Option<String>>(6)?.unwrap_or_default(),
            });
        }
    }
    Ok(groups
        .into_iter()
        .filter_map(|((name, _, overload), args)| {
            Some(template(
                target,
                name.as_deref(),
                overload.as_deref(),
                &args?,
            ))
        })
        .collect())
}

fn template(
    target: &Target,
    member: Option<&str>,
    overload: Option<&str>,
    args: &[Arg],
) -> (String, String) {
    let mut routine = format!(
        "{}.{}",
        identifier(&target.schema),
        identifier(&target.name)
    );
    if let Some(method) = member {
        routine.push('.');
        routine.push_str(&identifier(method));
    }
    let mut signature = member.unwrap_or(&target.name).to_owned();
    if let Some(n) = overload {
        signature.push_str(&format!(" #{n}"));
    }
    let mut vars = String::new();
    let mut start = String::new();
    let mut output = String::new();
    let mut has_cursor = false;
    let mut lhs = String::new();
    let mut named = Vec::new();
    let mut labels = Vec::new();
    for arg in args {
        let var = format!("v{}", arg.pos);
        vars.push_str(&format!("  {var} {};\n", arg.ty));
        if arg.pos == 0 {
            lhs = format!("{var} := ");
        } else {
            named.push(format!("{} => {var}", identifier(&arg.name)));
            labels.push(format!("{} {} {}", arg.name, arg.mode, arg.ty));
            if arg.mode.starts_with("IN") {
                start.push_str(&format!("  -- Preencha {var} antes da chamada.\n"));
            }
        }
        if (arg.pos == 0 || arg.mode != "IN") && arg.ty == "SYS_REFCURSOR" && !has_cursor {
            output.push_str(&format!("  :dbear_cursor := {var};\n"));
            has_cursor = true;
        }
    }
    if !vars.is_empty() {
        vars.insert_str(0, "DECLARE\n");
    }
    signature.push_str(&format!("({})", labels.join(", ")));
    (
        signature,
        format!(
            "{vars}BEGIN\n{start}  {lhs}{routine}({});\n{output}END;",
            named.join(", ")
        ),
    )
}

#[test]
fn quotes_package_and_members_and_keeps_composite_type() {
    let target = Target {
        schema: "Demo".into(),
        name: "P\"kg".into(),
        oid: 1,
        kind: ObjectKind::PackageBody,
    };
    let kind = ty(
        "PL/SQL RECORD",
        Some("Demo".into()),
        Some("P\"kg".into()),
        Some("Rec".into()),
    )
    .unwrap();
    let (label, sql) = template(
        &target,
        Some("Do"),
        Some("2"),
        &[
            Arg {
                pos: 1,
                name: "mix".into(),
                ty: kind,
                mode: "IN".into(),
            },
            Arg {
                pos: 2,
                name: "out".into(),
                ty: "SYS_REFCURSOR".into(),
                mode: "OUT".into(),
            },
        ],
    );
    assert!(label.contains("#2"));
    assert!(sql.contains("v1 \"Demo\".\"P\"\"kg\".\"Rec\";"));
    assert!(sql.contains("\"Do\"(\"mix\" => v1"));
    assert!(sql.contains(":dbear_cursor := v2;"));
}
