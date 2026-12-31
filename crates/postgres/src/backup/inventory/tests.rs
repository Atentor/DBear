use super::*;

#[test]
fn filtered_empty_inventory_cannot_be_applied() {
    assert!(parse_entries("; TOC Entries: 1\n; 3; not selected\n").is_err());
    assert!(parse_entries("1; 0 0 ENCODING - ENCODING\n2; 0 0 STDSTRINGS - STDSTRINGS\n").is_err());
    let entries = parse_entries("; header\n  17; 0 112 TABLE DATA Héllo world t owner\n").unwrap();
    assert_eq!(entries, ["TABLE DATA Héllo world t owner"]);
}

#[test]
fn exact_identifiers_and_no_empty_multischema_scope() {
    let mut cmd = Command::new("pg_dump");
    let selection = Selection::Tables {
        schema: "Mi.*".into(),
        names: vec!["Te\"st".into()],
    };
    selection
        .apply(&mut cmd, Operation::Dump(Scope::All))
        .unwrap();
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        ["--strict-names", "--table=\"Mi.*\".\"Te\"\"st\""]
    );
    let mut cmd = Command::new("pg_restore");
    selection.apply(&mut cmd, RESTORE).unwrap();
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        ["--strict-names", "--schema=Mi.*", "--table=Te\"st"]
    );
    assert!(Selection::Schemas(vec![]).apply(&mut cmd, RESTORE).is_err());
    assert!(
        Selection::Tables {
            schema: "public".into(),
            names: vec![]
        }
        .apply(&mut cmd, RESTORE)
        .is_err()
    );
}

#[test]
fn owners_and_table_names_may_contain_spaces() {
    let mut snapshot = Snapshot::default();
    let key = "TABLE Main Schema Minha Tabela".to_string();
    snapshot.objects.insert(
        key,
        Object {
            oid: 13,
            owner: "Login SQL".into(),
            valid: true,
            table: None,
        },
    );
    let (object, owner) = snapshot
        .lookup("TABLE DATA Main Schema Minha Tabela Login SQL")
        .unwrap();
    assert_eq!(object.oid, 13);
    assert_eq!(owner, "Login SQL");
}

#[test]
fn restoration_refuses_read_only_before_launching_tool() {
    let p = Profile {
        read_only: true,
        ..Profile::default()
    };
    assert!(
        command(&p, Path::new("."), RESTORE, &Selection::Database)
            .unwrap_err()
            .contains("consulta")
    );
}
