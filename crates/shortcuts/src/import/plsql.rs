use super::{MAX_ROWS, NATIVE, NO_MATCH, Report, TOO_MANY, virtual_key};
use crate::{Action, Chord};

pub(super) fn read(text: &str, report: &mut Report) -> Result<(), String> {
    let mut reading = false;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('[') {
            reading = line.eq_ignore_ascii_case("[KeyConfig]");
            continue;
        }
        if !reading || line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if report.skipped.len() + report.entries.len() >= MAX_ROWS {
            return Err(TOO_MANY.into());
        }
        let Some((name, code)) = line.split_once('=') else {
            report.skip(&format!("Linha {}", index + 1), "entrada inválida");
            continue;
        };
        let name = name.trim();
        match action(name) {
            Ok(action) => report.record(name, action, decode(code.trim())),
            Err(reason) => report.skip(name, reason),
        }
    }
    Ok(())
}

fn decode(value: &str) -> Result<Chord, String> {
    let code = value
        .parse::<u16>()
        .map_err(|_| "código de atalho inválido")?;
    if code == 0 {
        return Err("sem tecla atribuída".into());
    }
    if code & 0x1f00 != 0 {
        return Err("modificadores desconhecidos".into());
    }
    Ok(Chord::new(
        virtual_key(code & 0xff)?,
        code & 0x4000 != 0,
        code & 0x2000 != 0,
        code & 0x8000 != 0,
    ))
}

fn action(name: &str) -> Result<Action, &'static str> {
    use Action::*;
    // PL/SQL Developer versions have different levels under Edit and
    // different spacing, e.g. "Edit / Find  Replace" and "Edit / Search / Find Replace".
    let name = name
        .split_ascii_whitespace()
        .collect::<String>()
        .to_ascii_lowercase();
    let name = name
        .replace("edit/text/", "edit/")
        .replace("edit/search/", "edit/");
    Ok(match name.as_str() {
        "file/new/sqlwindow" => NewQuery,
        "file/open" | "file/open/sqlscript" => OpenFile,
        "file/save" => Save,
        "file/saveas" => SaveAs,
        "file/close" => CloseTab,
        "file/closeall" => CloseAll,
        "file/exit" | "edit/cut" | "edit/copy" | "edit/paste" => return Err(NATIVE),
        "edit/undo" => Undo,
        "edit/redo" => Redo,
        "edit/selectall" => SelectAll,
        "edit/recallstatement" => History,
        "edit/selection/indent" => Indent,
        "edit/selection/unindent" => Outdent,
        "edit/selection/uppercase" => Uppercase,
        "edit/selection/lowercase" => Lowercase,
        "edit/findreplace" | "edit/find" => Find,
        "edit/findnext" => FindNext,
        "edit/findprevious" => FindPrevious,
        "edit/replacenext" | "edit/replace" => ReplaceNext,
        "edit/findmatches" | "edit/findmatchingpair" => JumpPair,
        "edit/fullscreen" => Fullscreen,
        "edit/gotoline" => GoToLine,
        "edit/nexttabpage" => NextTab,
        "edit/previoustabpage" => PreviousTab,
        // The source's AutoSelect preference changes the scope of Execute.
        // Never infer permission to run a whole script from this INI entry.
        "session/execute" | "sqlwindow:executecurrentstatement" => Execute,
        "session/break" => Cancel,
        "session/commit" => Commit,
        "session/rollback" => Rollback,
        "debug/togglebreakpoint" => DebugBreakpoint,
        "debug/start" | "debug/run" => DebugContinue,
        "debug/stepinto" => DebugStepInto,
        "debug/stepover" => DebugStepOver,
        "debug/stop" => DebugStop,
        "tools/codeassistant" => Complete,
        "tools/sessions" => Sessions,
        "editor:startofdocument" => StartDocument,
        "editor:endofdocument" => EndDocument,
        "editor:startofline" => StartLine,
        "editor:endofline" => EndLine,
        "editor:deleteline" => DeleteLine,
        "editor:deletenextword" => DeleteNextWord,
        "editor:deleteprevword" | "editor:deletepreviousword" => DeletePreviousWord,
        "editor:wordleft" => WordLeft,
        "editor:wordright" => WordRight,
        "editor:gotobookmark" | "editor:nextbookmark" => NextBookmark,
        "editor:setbookmark" => ToggleBookmark,
        "editor:previousbookmark" => PreviousBookmark,
        "sqlwindow:fetchnextpage" => FetchNext,
        "sqlwindow:fetchlastpage" => FetchAll,
        _ => return Err(NO_MATCH),
    })
}
