use super::*;
use Action::*;

fn has(report: &Report, action: Action, key: &str) {
    assert!(
        report.entries.contains(&(action, key.parse().unwrap())),
        "{action:?} {key} in {report:?}"
    );
}

#[test]
fn plsql_uses_only_keyconfig_and_preserves_alternatives() {
    let source = "\u{feff}[Colors]\r\nSession / Commit=112\r\n\
        [keyconfig]\r\nFile / New / SQL Window=113\r\nEdit / Find  Replace=16454\r\n\
        Edit / Text / Redo=24666\r\nEdit / Selection / Uppercase=24614\r\n\
        Session / Execute=16397\r\nSQL Window: Execute current statement=16503\r\n\
        Session / Break=8219\r\nSession / Commit=121\r\nSession / Rollback=8313\r\n\
        SQL Window: Fetch next page=32802\r\nSQL Window: Fetch last page=32803\r\n\
        Editor: Start of Document=16417\r\nEditor: Word Right=16423\r\n\
        Debug / Step Into=16462\r\nFile / New / Test Window=114\r\n\
        Edit / Copy=16451\r\n[Oracle]\r\nSession / Commit=113";
    let report = parse(source.as_bytes()).unwrap();
    assert_eq!(report.entries.len(), 14);
    assert_eq!(report.skipped.len(), 2);
    assert!(report.skipped[0].contains(NO_MATCH));
    assert!(report.skipped[1].contains(NATIVE));
    for (action, key) in [
        (NewQuery, "F2"),
        (Find, "Ctrl+F"),
        (Redo, "Ctrl+Shift+Z"),
        (Uppercase, "Ctrl+Shift+Up"),
        (Execute, "Ctrl+Enter"),
        (Execute, "Ctrl+F8"),
        (Cancel, "Shift+Esc"),
        (Commit, "F10"),
        (Rollback, "Shift+F10"),
        (FetchNext, "Alt+PageDown"),
        (FetchAll, "Alt+End"),
        (StartDocument, "Ctrl+PageUp"),
        (WordRight, "Ctrl+Right"),
        (DebugStepInto, "Ctrl+N"),
    ] {
        has(&report, action, key);
    }
}

#[test]
fn plsql_handles_windows_encodings_and_reports_unsupported_values() {
    let utf16: Vec<_> = "\u{feff}[KeyConfig]\nFile / Save=16467\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    has(&parse(&utf16).unwrap(), Save, "Ctrl+S");
    let data = b"[Fonts]\nName=\xe9\n[KeyConfig]\n; line\nFile / Save=16467\n\
        Session / Execute=0\nSession / Break=3333\nEdit / Undo=65537\n\
        Editor: Word Left=abc\nSession / Rollback=255\nbroken\nSession / Commit=65";
    let report = parse(data).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.skipped.len(), 7);
}

#[test]
fn eclipse_csv_prefers_ids_over_translated_labels_and_preserves_quoted_fields() {
    let data = br#""SQL, editor","Exemplo ""1""","Ctrl+Enter","SQL","org.jkiss.dbeaver.ui.editors.sql.run.statement"
"SQL","Executar consulta SQL","Alt+X","SQL","org.jkiss.dbeaver.ui.editors.sql.run.script"
"SQL","Run","Ctrl+Enter","SQL","org.jkiss.dbeaver.ui.editors.sql.run.statement"
"Edit","Localizar","Ctrl+,","Editor","org.eclipse.ui.edit.findReplace"
"SQL","Run","Ctrl+K Ctrl+X","SQL","org.jkiss.dbeaver.ui.editors.sql.run.statement"
"SQL","Execute SQL query","Alt+N","SQL","org.jkiss.dbeaver.core.sql.script.run.scriptNative"
"Data","Copy row","Ctrl+Alt+Insert","Grid","org.jkiss.dbeaver.core.resultset.row.copy""#;
    let report = parse(data).unwrap();
    has(&report, Execute, "Ctrl+Enter");
    has(&report, ExecuteSelectionOrScript, "Alt+X");
    has(&report, Find, "Ctrl+,");
    assert_eq!(report.entries.len(), 3);
    assert_eq!(report.skipped.len(), 3);
    let legacy = parse(b"SQL,Execute SQL query,Ctrl+F8,SQL\n").unwrap();
    has(&legacy, Execute, "Ctrl+F8");
}

#[test]
fn pgadmin_requires_structured_shortcuts_and_explicit_modifiers() {
    let report = parse(br#"{"preferences":{
        "sqleditor:keyboard_shortcuts:execute_cursor":{"key":{"key_code":116,"char":"F5"},"control":false,"shift":false,"alt":true},
        "sqleditor:keyboard_shortcuts:execute_script":{"key":{"key_code":116}},
        "editor:keyboard_shortcuts:find":{"key":{"key_code":70,"char":"f"},"control":true,"shift":false,"alt":false,"ctrl_is_meta":true},
        "browser:display:show_system_objects":true,
        "unknown:keyboard_shortcuts:execute_script":{"key":{"key_code":112}}
    }}"#).unwrap();
    has(&report, Execute, "Alt+F5");
    has(&report, Find, "Ctrl+F");
    assert_eq!(report.entries.len(), 2);
    assert_eq!(report.skipped.len(), 2);
}

#[test]
fn malformed_csv_rows_do_not_hide_valid_customizations() {
    let csv = b"Category,Command,Binding,When,ID\n\
        SQL,Run,Ctrl+F8\n\
        SQL,Run,Ctrl+F8,SQL,org.jkiss.dbeaver.ui.editors.sql.run.statement\n\
        File,Connect,Ctrl+Shift+N,Window,org.jkiss.dbeaver.core.new.connection\n\
        Editor,Move,CTRL+SHIFT+ARROW_DOWN,SQL,org.eclipse.ui.edit.text.moveLineDown";
    let report = parse(csv).unwrap();
    assert_eq!(report.skipped.len(), 1);
    has(&report, Execute, "Ctrl+F8");
    has(&report, NewConnection, "Ctrl+Shift+N");
    has(&report, MoveLineDown, "Ctrl+Shift+Down");
}

#[test]
fn rejects_missing_or_corrupt_files() {
    for data in [
        b"" as &[u8],
        b"{}",
        b"[Editor]\nFile / Save=16467",
        b"[KeyConfig]\n",
        b"[KeyConfig]\0",
        b"\xff\xfe[",
    ] {
        assert!(parse(data).is_err());
    }
    assert!(parse(&vec![0; 2 * 1024 * 1024 + 1]).is_err());
}

#[test]
fn preset_keys_are_supported_and_do_not_clash_with_each_other() {
    for &name in PRESETS {
        let report = preset(name);
        assert!(report.skipped.is_empty(), "{name}: {:?}", report.skipped);
        assert!(!report.entries.is_empty());
        let preview = crate::profile::Preview::preset(name);
        assert_eq!(preview.recognized, report.entries.len());
        let serialized = crate::profile::export(&preview.keys).unwrap();
        let restored = crate::profile::read(&serialized, crate::Bindings::factory()).unwrap();
        assert_eq!(restored.keys, preview.keys, "{name}");
        for (i, &(action, key)) in report.entries.iter().enumerate() {
            assert!(
                preview.keys.keys(action).contains(&key),
                "{name}: {action:?} {key}"
            );
            assert!(
                !report.entries[..i]
                    .iter()
                    .any(|&(old, chord)| action.overlaps(old) && key == chord),
                "{name}: repeated {action:?} {key}"
            );
        }
    }
    has(&preset("DBeaver"), ExecuteSelectionOrScript, "Alt+X");
    has(&preset("pgAdmin 4"), Execute, "Alt+F5");
    has(&preset("DataGrip"), DeleteLine, "Ctrl+Y");
    has(&preset("SSMS"), ExecuteSelectionOrScript, "F5");
    has(&preset("Oracle SQL Developer"), History, "F8");
}
