use super::{MAX_ROWS, NO_MATCH, Report, TOO_MANY, virtual_key};
use crate::{Action, Chord};
use serde::Deserialize;
use serde_json::Value;

// Only read supplied preferences.json keys, never open the pgAdmin database.
pub(super) fn read(text: &str, report: &mut Report) -> Result<(), String> {
    let data: Value = serde_json::from_str(text).map_err(|_| "JSON de atalhos inválido.")?;
    let preferences = data
        .get("preferences")
        .and_then(Value::as_object)
        .ok_or("O JSON não contém um objeto preferences do pgAdmin.")?;
    for (name, value) in preferences {
        let Some((module, command)) = name.split_once(":keyboard_shortcuts:") else {
            continue;
        };
        if report.skipped.len() + report.entries.len() >= MAX_ROWS {
            return Err(TOO_MANY.into());
        }
        if let Some(action) = action(module, command) {
            report.record(name, action, decode(value));
        } else {
            report.skip(name, NO_MATCH);
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Shortcut {
    control: bool,
    shift: bool,
    alt: bool,
    key: Key,
}

#[derive(Deserialize)]
struct Key {
    key_code: u16,
}

fn decode(value: &Value) -> Result<Chord, String> {
    let data = Shortcut::deserialize(value).map_err(|_| "atalho de pgAdmin inválido")?;
    Ok(Chord::new(
        virtual_key(data.key.key_code)?,
        data.control,
        data.shift,
        data.alt,
    ))
}

fn action(module: &str, command: &str) -> Option<Action> {
    use Action::*;
    Some(match (module, command) {
        ("sqleditor", "execute_script") => ExecuteSelectionOrScript,
        ("sqleditor", "execute_cursor") => Execute,
        ("sqleditor", "btn_cancel_query") => Cancel,
        ("sqleditor", "commit_transaction") => Commit,
        ("sqleditor", "rollback_transaction") => Rollback,
        ("sqleditor", "download_results") => GridExport,
        ("sqleditor", "btn_add_row") => GridInsert,
        ("sqleditor", "btn_delete_row") => GridDelete,
        ("sqleditor", "btn_filter_dialog") => GridFilter,
        ("sqleditor", "btn_open_file") => OpenFile,
        ("sqleditor", "btn_save_file") => Save,
        ("sqleditor", "auto_complete") => Complete,
        ("sqleditor" | "debugger", "move_next") | ("browser", "tabbed_panel_forward") => NextTab,
        ("sqleditor" | "debugger", "move_previous") | ("browser", "tabbed_panel_backward") => {
            PreviousTab
        }
        ("editor", "find") => Find,
        ("editor", "replace") => Replace,
        ("editor", "goto_line_col") => GoToLine,
        ("editor", "comment") => LineComment,
        ("browser", "sub_menu_query_tool") => NewQuery,
        ("browser", "close_tab_panel") => CloseTab,
        ("browser", "toggle_object_explorer") => ToggleExplorer,
        ("browser", "sub_menu_refresh") => Refresh,
        ("browser", "sub_menu_properties") => ExplorerProperties,
        ("browser", "sub_menu_delete") => ExplorerDelete,
        ("debugger", "btn_start") => DebugContinue,
        ("debugger", "btn_stop") => DebugStop,
        ("debugger", "btn_step_into") => DebugStepInto,
        ("debugger", "btn_step_over") => DebugStepOver,
        ("debugger", "btn_toggle_breakpoint") => DebugBreakpoint,
        _ => return None,
    })
}
