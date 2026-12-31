use super::{MAX_ROWS, NATIVE, NO_MATCH, Report, TOO_MANY};
use crate::{Action, Chord};

/// Eclipse KeyController.exportCSV writes category, label, trigger, context
/// and command ID, with no header. Older exports omit the stable ID.
pub(super) fn read(text: &str, report: &mut Report) -> Result<(), String> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let mut recognized = false;
    for (index, row) in reader.records().enumerate() {
        if index >= MAX_ROWS {
            return Err(TOO_MANY.into());
        }
        let row = row.map_err(|_| format!("Registro CSV inválido na posição {}.", index + 1))?;
        if !(4..=5).contains(&row.len()) {
            report.skip(&format!("Registro CSV {}", index + 1), "colunas inválidas");
            continue;
        }
        let name = &row[1];
        let key = &row[2];
        if index == 0 && (key.eq_ignore_ascii_case("binding") || key.eq_ignore_ascii_case("atalho"))
        {
            continue;
        }
        let id = row.get(4).unwrap_or_default();
        let action = if id.is_empty() {
            legacy_action(name)
        } else {
            recognized |= id.starts_with("org.jkiss.dbeaver.") || id.starts_with("org.eclipse.");
            by_id(id)
        };
        match action {
            Ok(action) => {
                recognized = true;
                report.record(name, action, decode(key));
            }
            Err(reason) => report.skip(name, reason),
        }
    }
    if !recognized {
        return Err("Use um INI com [KeyConfig], um CSV de atalhos do DBeaver ou um JSON de preferências do pgAdmin.".into());
    }
    Ok(())
}

fn decode(text: &str) -> Result<Chord, String> {
    let (prefix, key) = text
        .rsplit_once('+')
        .map_or(("", text), |(p, k)| (p, k.trim()));
    let key = match key.to_ascii_uppercase().as_str() {
        "ARROW_UP" | "UP" | "↑" => "Up",
        "ARROW_DOWN" | "DOWN" | "↓" => "Down",
        "ARROW_LEFT" | "LEFT" | "←" => "Left",
        "ARROW_RIGHT" | "RIGHT" | "→" => "Right",
        "PAGE_UP" | "PGUP" => "PageUp",
        "PAGE_DOWN" | "PGDN" => "PageDown",
        "ESC" => "Esc",
        "INS" => "Insert",
        "DEL" => "Delete",
        "BS" => "Backspace",
        "CR" | "RETURN" => "Enter",
        _ => return text.parse(),
    };
    if prefix.is_empty() {
        key.parse()
    } else {
        format!("{prefix}+{key}").parse()
    }
}

fn by_id(id: &str) -> Result<Action, &'static str> {
    use Action::*;
    Ok(match id {
        "org.jkiss.dbeaver.core.new.connection" => NewConnection,
        "org.jkiss.dbeaver.core.sql.editor.create"
        | "org.jkiss.dbeaver.core.sql.editor.console" => NewQuery,
        "org.jkiss.dbeaver.core.commit" => Commit,
        "org.jkiss.dbeaver.core.rollback" => Rollback,
        "org.jkiss.dbeaver.core.object.open" => ExplorerProperties,
        "org.jkiss.dbeaver.core.resultset.fetch.page" => FetchNext,
        "org.jkiss.dbeaver.core.resultset.fetch.all" => FetchAll,
        "org.jkiss.dbeaver.core.resultset.row.add" => GridInsert,
        "org.jkiss.dbeaver.core.resultset.row.delete" => GridDelete,
        "org.jkiss.dbeaver.core.resultset.row.copy" => GridDuplicate,
        "org.jkiss.dbeaver.core.resultset.row.edit" => GridEditWindow,
        "org.jkiss.dbeaver.core.resultset.row.edit.inline" => GridEdit,
        "org.jkiss.dbeaver.core.resultset.cell.reset" => GridReset,
        "org.jkiss.dbeaver.core.resultset.focus.filter" => GridFilter,
        "org.jkiss.dbeaver.ui.editors.sql.run.statement" => Execute,
        "org.jkiss.dbeaver.ui.editors.sql.run.script" => ExecuteSelectionOrScript,
        "org.jkiss.dbeaver.ui.editors.sql.cancel.query" => Cancel,
        "org.jkiss.dbeaver.ui.editors.sql.toggle.result.panel" => ToggleResults,
        "org.jkiss.dbeaver.ui.editors.sql.comment.single" => LineComment,
        "org.jkiss.dbeaver.ui.editors.sql.comment.multi" => BlockComment,
        "org.jkiss.dbeaver.ui.editors.sql.gotoMatchingBracket" => JumpPair,
        "org.jkiss.dbeaver.ui.editors.sql.selectToMatchingBracket" => SelectInside,
        "org.jkiss.dbeaver.ui.editors.sql.rename" => RenameTab,
        "org.jkiss.dbeaver.ui.editors.sql.open.file" | "org.eclipse.ui.edit.text.openLocalFile" => {
            OpenFile
        }
        "org.eclipse.ui.file.save" => Save,
        "org.eclipse.ui.file.saveAs" => SaveAs,
        "org.eclipse.ui.file.close" => CloseTab,
        "org.eclipse.ui.file.closeAll" => CloseAll,
        "org.eclipse.ui.file.refresh" => Refresh,
        "org.eclipse.ui.window.nextEditor" => NextTab,
        "org.eclipse.ui.window.previousEditor" => PreviousTab,
        "org.eclipse.ui.edit.cut" | "org.eclipse.ui.edit.copy" | "org.eclipse.ui.edit.paste" => {
            return Err(NATIVE);
        }
        "org.eclipse.ui.edit.undo" => Undo,
        "org.eclipse.ui.edit.redo" => Redo,
        "org.eclipse.ui.edit.selectAll" => SelectAll,
        "org.eclipse.ui.edit.rename" => ExplorerRename,
        "org.eclipse.ui.edit.delete" => ExplorerDelete,
        "org.eclipse.ui.edit.findReplace" => Find,
        "org.eclipse.ui.edit.findNext" => FindNext,
        "org.eclipse.ui.edit.findPrevious" => FindPrevious,
        "org.eclipse.ui.edit.text.contentAssist.proposals" => Complete,
        "org.eclipse.ui.edit.text.upperCase" => Uppercase,
        "org.eclipse.ui.edit.text.lowerCase" => Lowercase,
        "org.eclipse.ui.edit.text.delete.line" => DeleteLine,
        "org.eclipse.ui.edit.text.copyLineDown" | "org.eclipse.ui.edit.text.copyLineUp" => {
            Duplicate
        }
        "org.eclipse.ui.edit.text.moveLineDown" => MoveLineDown,
        "org.eclipse.ui.edit.text.moveLineUp" => MoveLineUp,
        "org.eclipse.ui.edit.text.goto.line" => GoToLine,
        "org.eclipse.ui.edit.text.goto.lineStart" => StartLine,
        "org.eclipse.ui.edit.text.goto.lineEnd" => EndLine,
        "org.eclipse.ui.edit.text.goto.textStart" => StartDocument,
        "org.eclipse.ui.edit.text.goto.textEnd" => EndDocument,
        "org.eclipse.ui.edit.text.goto.wordNext" => WordRight,
        "org.eclipse.ui.edit.text.goto.wordPrevious" => WordLeft,
        "org.eclipse.ui.edit.text.deleteNextWord" => DeleteNextWord,
        "org.eclipse.ui.edit.text.deletePreviousWord" => DeletePreviousWord,
        _ => return Err(NO_MATCH),
    })
}

// Exact labels only. Never infer an operation from arbitrary keywords or
// fall back to a translated name when a more precise command ID is present.
fn legacy_action(name: &str) -> Result<Action, &'static str> {
    use Action::*;
    Ok(match name.to_lowercase().as_str() {
        "execute sql query" | "execute sql statement" | "executar consulta sql" => Execute,
        "execute sql script" | "executar script sql" => ExecuteSelectionOrScript,
        "cancel active query" | "cancelar consulta ativa" => Cancel,
        "toggle line comment" | "alternar comentário de linha" => LineComment,
        "toggle block comment" | "alternar comentário de bloco" => BlockComment,
        "go to matching bracket" => JumpPair,
        "select to the matching bracket" => SelectInside,
        "content assist" => Complete,
        "find and replace" | "localizar e substituir" => Find,
        "find next" | "localizar próximo" => FindNext,
        "find previous" | "localizar anterior" => FindPrevious,
        "delete line" | "excluir linha" => DeleteLine,
        "undo" | "desfazer" => Undo,
        "redo" | "refazer" => Redo,
        "select all" | "selecionar tudo" => SelectAll,
        "save" | "salvar" => Save,
        "save as" | "salvar como" => SaveAs,
        "open file" | "abrir arquivo" => OpenFile,
        "refresh" | "atualizar" => Refresh,
        _ => return Err(NO_MATCH),
    })
}
