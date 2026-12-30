use super::{App, Id, Profile, same_target};
use crate::ui_diagnostics::{self, Stage};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

enum Completed {
    Open {
        path: PathBuf,
        text: Arc<String>,
        selected: Option<Id>,
        profile: Option<Box<Profile>>,
        active: Option<Id>,
        navigation_revision: u64,
    },
    Save(PathBuf, Arc<String>, Id),
    Copy(PathBuf),
}

pub(super) struct Task {
    pub saving: Option<Id>,
    done: mpsc::Receiver<Result<Completed, String>>,
}

impl App {
    pub(crate) fn script_pending(&self) -> bool {
        self.script_task.is_some()
    }

    pub(crate) fn script_operation_status(&self) -> Option<&'static str> {
        self.script_task.as_ref().map(|task| {
            if task.saving.is_some() {
                "Salvando script…"
            } else {
                "Abrindo script…"
            }
        })
    }

    fn script_job(
        &mut self,
        saving: Option<Id>,
        job: impl FnOnce() -> Result<Completed, String> + Send + 'static,
    ) {
        let (tx, done) = mpsc::sync_channel(1);
        let ctx = self.ctx.clone();
        match std::thread::Builder::new()
            .name("dbear-script".into())
            .spawn(move || {
                let _ = tx.send(job());
                ctx.request_repaint();
            }) {
            Ok(_) => self.script_task = Some(Task { saving, done }),
            Err(e) => self.notice = Some(format!("Falha ao iniciar a operação com o script. {e}")),
        }
    }

    pub fn open_file(&mut self) {
        if self.script_pending() {
            return;
        }
        let path = {
            let _timing = ui_diagnostics::operation(Stage::FileDialog);
            rfd::FileDialog::new()
                .add_filter("Script SQL", &["sql"])
                .pick_file()
        };
        if let Some(path) = path {
            self.read_script(path);
        }
    }

    fn read_script(&mut self, path: PathBuf) {
        if let Some(t) = self.tabs.iter().find(|t| t.path.as_ref() == Some(&path)) {
            self.activate(Some(t.id));
            return;
        }
        let selected = self.selected;
        let profile = self.connection(selected).map(|c| c.profile.clone());
        let active = self.active;
        let navigation_revision = self.navigation_revision;
        self.script_job(None, move || {
            let mut timing = ui_diagnostics::operation(Stage::FileRead);
            let sql = fs::read_to_string(&path)
                .map_err(|e| format!("Falha ao ler o arquivo SQL em UTF-8. {e}"))?;
            timing.work(1, sql.len());
            Ok(Completed::Open {
                path,
                text: Arc::new(sql),
                selected,
                profile: profile.map(Box::new),
                active,
                navigation_revision,
            })
        });
    }

    pub fn save_file(&mut self, as_new: bool) {
        if self.script_pending() {
            return;
        }
        let Some(tab) = self.tab().filter(|tab| tab.script_editor()) else {
            return;
        };
        let path = tab.path.clone().filter(|_| !as_new).or_else(|| {
            let _timing = ui_diagnostics::operation(Stage::FileDialog);
            rfd::FileDialog::new()
                .add_filter("Script SQL", &["sql"])
                .set_file_name(format!("{}.sql", tab.name.trim_end_matches(".sql")))
                .save_file()
        });
        let Some(path) = path else { return };
        if self
            .tabs
            .iter()
            .any(|t| t.id != tab.id && t.path.as_ref() == Some(&path))
        {
            self.notice = Some("Este arquivo já está aberto em outra aba.".into());
            return;
        }
        let original = (!as_new && tab.path.is_some()).then(|| Arc::clone(&tab.original));
        let id = tab.id;
        let copy = tab.object.is_some() || tab.oracle_editor.is_some();
        let text = tab.editor.text.snapshot();
        self.script_job(Some(id), move || {
            let mut timing = ui_diagnostics::operation(Stage::FileWrite);
            timing.work(1, text.len());
            // Compare before staging and once more before the atomic replace.
            let expected = original.as_deref().map(String::as_str);
            if let Some(expected) = expected {
                match compare_file(&path, expected, Some(&text)) {
                    Ok((_, true)) => return Ok(Completed::Save(path, text, id)),
                    Ok((true, _)) => {}
                    _ => return Err("O arquivo mudou ou está indisponível. Use Salvar como (Ctrl+Shift+S) para guardar o texto desta aba.".into()),
                }
            }
            save(&path, expected, |out| out.write_all(text.as_bytes()))
                .map_err(|e| format!("Não foi possível salvar o script. {e}"))?;
            if copy { Ok(Completed::Copy(path)) } else { Ok(Completed::Save(path, text, id)) }
        });
    }

    pub(super) fn poll_script(&mut self) {
        let Some(task) = &self.script_task else {
            return;
        };
        let result = match task.done.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err("Operação com o arquivo SQL interrompida.".into()),
        };
        self.script_task = None;
        self.schedule_workspace();
        match result {
            Ok(Completed::Open {
                path,
                text,
                selected,
                profile,
                active,
                navigation_revision,
            }) => {
                let mut timing = ui_diagnostics::measure(Stage::OpenScript);
                timing.work(1, text.len());
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let foreground = self.active == active
                    && self.selected == selected
                    && self.navigation_revision == navigation_revision
                    && self.dialog.is_none();
                let selected = self
                    .connection(selected)
                    .filter(|c| {
                        profile
                            .as_deref()
                            .is_some_and(|p| same_target(p, &c.profile))
                    })
                    .map(|c| c.id);
                let tab =
                    self.push_tab_with_original(name, Arc::clone(&text), text, selected, None);
                tab.path = Some(path);
                let id = tab.id;
                // A slow disk must not redirect typing from another tab.
                if !foreground {
                    return;
                }
                self.activate(Some(id));
                if selected.is_none() && self.dialog.is_none() && !self.connections.is_empty() {
                    self.choose(super::ChooseAction::Tab);
                }
            }
            Ok(Completed::Save(path, text, id)) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    // Edits made since Ctrl+S must remain dirty.
                    tab.original = text;
                    tab.name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    tab.path = Some(path);
                }
            }
            Ok(Completed::Copy(path)) => {
                self.confirmation = Some((
                    format!("Cópia do script salva em {}.", path.display()),
                    std::time::Instant::now(),
                ));
            }
            Err(e) => self.notice = Some(e),
        }
    }
}

/// Check both possibilities in one pass and bounded memory, even if an
/// external program replaced the file with a much larger one. Compare raw
/// bytes so transport chunks can split a UTF-8 character or CRLF safely.
fn compare_file(path: &Path, expected: &str, draft: Option<&str>) -> io::Result<(bool, bool)> {
    let mut file = io::BufReader::with_capacity(64 * 1024, fs::File::open(path)?);
    let mut expected = Some(expected.as_bytes());
    let mut draft = draft.map(str::as_bytes);
    while expected.is_some() || draft.is_some() {
        let chunk = file.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        expected = expected.and_then(|s| s.strip_prefix(chunk));
        draft = draft.and_then(|s| s.strip_prefix(chunk));
        let len = chunk.len();
        file.consume(len);
    }
    Ok((expected == Some(&[]), draft == Some(&[])))
}

/// Stage the complete UTF-8 script on the same volume, then replace the destination.
pub(super) fn save(
    path: &Path,
    expected: Option<&str>,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let target = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => path.to_owned(),
        Err(e) => return Err(e),
    };
    let dir = target
        .parent()
        .ok_or_else(|| io::Error::other("Caminho inválido"))?;
    let mut staging = tempfile::NamedTempFile::new_in(dir)?;
    write(staging.as_file_mut())?;
    if let Ok(metadata) = fs::metadata(&target) {
        if !metadata.is_file() || metadata.permissions().readonly() {
            return Err(io::Error::other("Arquivo indisponível para escrita."));
        }
        #[cfg(unix)]
        staging.as_file().set_permissions(metadata.permissions())?;
    }
    staging.as_file().sync_all()?;
    if let Some(expected) = expected
        && !compare_file(&target, expected, None)?.0
    {
        return Err(io::Error::other(
            "O arquivo mudou. Use Salvar como para guardar a edição.",
        ));
    }
    staging.persist(&target)?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn wait(app: &mut App) {
        let start = std::time::Instant::now();
        while app.script_pending() {
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(1));
            app.poll_script();
        }
    }

    #[test]
    fn save_completes_on_its_own_tab_without_marking_new_edits_clean() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("script.sql");
        fs::write(&path, "before").unwrap();
        let mut app = App::new(&Default::default(), Ok(Default::default()));
        app.read_script(path.clone());
        wait(&mut app);
        assert!(Arc::ptr_eq(
            &app.tabs[0].editor.text.snapshot(),
            &app.tabs[0].original
        ));
        app.tabs[0].editor.text = "saved".into();
        app.save_file(false);
        app.tabs[0].editor.text = "new edit".into();
        app.new_tab(None, "other".into(), None);
        wait(&mut app);
        assert_eq!(fs::read_to_string(path).unwrap(), "saved");
        assert_eq!(app.tabs[0].original.as_str(), "saved");
        assert!(app.tabs[0].dirty());
        assert_eq!(app.tab().unwrap().editor.text, "other");
        app.activate(Some(app.tabs[0].id));
        app.save_file(false);
        app.activate(None);
        wait(&mut app);
        assert!(!app.tabs[0].dirty());
    }
    #[test]
    fn failed_write_and_concurrent_edit_keep_the_last_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.sql");
        fs::write(&path, "original").unwrap();
        let result = save(&path, Some("original"), |out| {
            out.write_all(b"half")?;
            Err(io::ErrorKind::StorageFull.into())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        assert!(
            save(&path, Some("original"), |out| {
                out.write_all(b"new")?;
                fs::write(&path, "external")
            })
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn opening_a_script_keeps_its_original_profile_after_a_tab_switch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("script.sql");
        fs::write(&path, "select 'ação';").unwrap();
        let mut app = App::new(
            &Default::default(),
            Ok(settings::Settings {
                profiles: vec![
                    Profile {
                        database: "primeiro".into(),
                        ..Default::default()
                    },
                    Profile {
                        database: "segundo".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
        );
        app.selected = Some(0);
        app.read_script(path.clone());
        app.new_tab(None, "typing here".into(), Some(1));
        wait(&mut app);
        assert_eq!(app.tab().unwrap().editor.text, "typing here");
        let loaded = app.tabs.last().unwrap();
        assert_eq!(loaded.path, Some(path));
        assert_eq!(loaded.connection, Some(0));
        assert_eq!(loaded.editor.text, "select 'ação';");
        assert!(!loaded.dirty());

        let second_path = dir.path().join("later.sql");
        fs::write(&second_path, "select 2;").unwrap();
        let original_focus = app.active;
        app.read_script(second_path.clone());
        assert_eq!(app.script_operation_status(), Some("Abrindo script…"));
        app.activate(Some(app.tabs[1].id));
        app.activate(original_focus);
        wait(&mut app);
        assert_eq!(app.active, original_focus);
        assert_eq!(app.tabs.last().unwrap().path, Some(second_path));
        assert_eq!(app.script_operation_status(), None);
    }

    #[test]
    fn recovery_compare_file_checks_every_chunk_and_end_of_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multibyte.sql");
        let draft = format!("{}🐻\r\n", "a".repeat(65_535));
        let shorter = &draft[..draft.len() - 2];
        fs::write(&path, &draft).unwrap();
        assert_eq!(
            compare_file(&path, shorter, Some(&draft)).unwrap(),
            (false, true)
        );
        fs::write(&path, shorter).unwrap();
        assert_eq!(
            compare_file(&path, shorter, Some(&draft)).unwrap(),
            (true, false)
        );
        fs::write(&path, []).unwrap();
        assert_eq!(compare_file(&path, "", None).unwrap(), (true, false));
        fs::write(&path, [0xff]).unwrap();
        assert_eq!(
            compare_file(&path, "", Some(&draft)).unwrap(),
            (false, false)
        );
    }
}
