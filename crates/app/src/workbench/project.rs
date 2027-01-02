//! Local textual search across the profile's open editors and a folder the user picks.
//! The worker only reads UTF-8 SQL files. It never starts a database session or a VCS.
use super::{App, Id, Tool, heading};
use crate::model::preferences::Job;
use sql_editor::ProjectSearch;
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_BYTES: usize = 48 * 1024 * 1024;
const MAX_HITS: usize = 300;
const MAX_ENTRIES: usize = 12_000;

#[derive(Default)]
pub(super) struct Search {
    needle: String,
    case_sensitive: bool,
    folder: Option<PathBuf>,
    pending: Option<Job<Results>>,
    cancelled: Arc<AtomicBool>,
    results: Option<Result<Results, String>>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Source {
    tab: Option<Id>,
    path: Option<PathBuf>,
    label: String,
    sql: Arc<String>,
}

struct Hit {
    source: Arc<Source>,
    line: usize,
    selection: [usize; 2],
    preview: String,
}

#[derive(Default)]
struct Results {
    hits: Vec<Hit>,
    skipped: usize,
    count: usize,
    bytes: usize,
    partial: bool,
}

impl Results {
    fn scan(&mut self, source: Source, query: &ProjectSearch) {
        if source.sql.len() > MAX_FILE {
            self.skipped += 1;
            return;
        }
        self.bytes += source.sql.len();
        if self.bytes > MAX_BYTES {
            self.partial = true;
            return;
        }
        self.count += 1;
        let source = Arc::new(source);
        for (line, selection, preview) in query.lines(&source.sql) {
            self.hits.push(Hit {
                source: Arc::clone(&source),
                line,
                selection,
                preview,
            });
            if self.hits.len() >= MAX_HITS {
                self.partial = true;
                break;
            }
        }
    }
}

fn find(
    query: ProjectSearch,
    tabs: Vec<Source>,
    folder: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
) -> Result<Results, String> {
    let mut out = Results::default();
    let mut known = HashSet::new();
    for tab in tabs {
        if out.partial || cancel.load(Ordering::Acquire) {
            return Ok(out);
        }
        if let Some(path) = &tab.path {
            known.insert(path.clone());
        }
        out.scan(tab, &query);
    }
    let Some(root) = folder else { return Ok(out) };
    let mut stack = vec![root.clone()];
    let mut entries = 0;
    while let Some(dir) = stack.pop() {
        let children = match fs::read_dir(&dir) {
            Ok(children) => children,
            Err(e) if dir == root => return Err(format!("Não foi possível ler a pasta. {e}")),
            Err(_) => {
                out.skipped += 1;
                continue;
            }
        };
        for child in children {
            entries += 1;
            if out.partial || entries > MAX_ENTRIES || cancel.load(Ordering::Acquire) {
                out.partial = true;
                return Ok(out);
            }
            let Ok(child) = child else {
                out.skipped += 1;
                continue;
            };
            let Ok(info) = child.metadata() else {
                out.skipped += 1;
                continue;
            };
            if info.is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                // Ignore directory junctions and reparse points, including cloud placeholders.
                if info.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            let path = child.path();
            if info.is_dir() {
                if !matches!(
                    child.file_name().to_str(),
                    Some(".git" | "target" | "node_modules" | ".svn")
                ) {
                    stack.push(path);
                }
                continue;
            }
            if !info.is_file()
                || known.contains(&path)
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sql"))
            {
                continue;
            }
            let mut sql = String::new();
            if info.len() > MAX_FILE as u64
                || fs::File::open(&path)
                    .and_then(|f| f.take(MAX_FILE as u64 + 1).read_to_string(&mut sql))
                    .is_err()
            {
                out.skipped += 1;
                continue;
            }
            let label = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .display()
                .to_string();
            out.scan(
                Source {
                    tab: None,
                    label,
                    path: Some(path),
                    sql: Arc::new(sql),
                },
                &query,
            );
        }
    }
    Ok(out)
}

impl App {
    pub(super) fn project_menu(&mut self, ui: &mut egui::Ui) -> bool {
        let can_search = self.tab().is_some_and(|t| t.script_editor());
        if ui
            .add_enabled(
                can_search,
                egui::Button::new("Pesquisar em abas, arquivos e catálogo…"),
            )
            .clicked()
        {
            ui.close();
            self.open_tool(Tool::Project(Box::default()));
            return true;
        }
        self.query_locations.retain(|(id, connection, _)| {
            self.tabs
                .iter()
                .any(|t| t.id == *id && t.connection == *connection && t.script_editor())
        });
        if ui
            .add_enabled(
                !self.query_locations.is_empty(),
                egui::Button::new("Voltar ao trecho anterior"),
            )
            .clicked()
            && let Some((id, _, selection)) = self.query_locations.pop_front()
        {
            ui.close();
            self.focus_tab(Some(id));
            self.tab_mut().unwrap().editor.restore_selection(selection);
            return true;
        }
        false
    }

    fn reveal_hit(&mut self, connection: Option<Id>, hit: &Hit) -> Result<(), String> {
        let current = self.tab().ok_or("A aba foi fechada.")?;
        let origin = (
            current.id,
            current.connection,
            current.editor.selection_indices(),
        );
        let source = &hit.source;
        let target = match source.tab {
            Some(id) => {
                self.tabs
                    .iter()
                    .find(|t| {
                        t.id == id
                            && t.connection == connection
                            && t.script_editor()
                            && t.editor.text == source.sql.as_str()
                    })
                    .ok_or("O texto ou o destino mudou. Pesquise novamente.")?;
                id
            }
            None => {
                let path = source.path.as_ref().ok_or("Caminho indisponível.")?;
                if self.tabs.iter().any(|t| t.path.as_ref() == Some(path)) {
                    return Err(
                        "O arquivo já está aberto em outra aba. Confira o perfil dessa aba.".into(),
                    );
                }
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let tab = self.push_tab_with_original(
                    name,
                    Arc::clone(&source.sql),
                    Arc::clone(&source.sql),
                    connection,
                    None,
                );
                tab.path = Some(path.clone());
                tab.id
            }
        };
        self.query_locations.push_front(origin);
        self.query_locations.truncate(40);
        self.focus_tab(Some(target));
        self.tab_mut()
            .unwrap()
            .editor
            .restore_selection(hit.selection);
        Ok(())
    }
}

impl Search {
    pub(super) fn show(
        &mut self,
        app: &mut App,
        ui: &mut egui::Ui,
        connection: Option<Id>,
        max: f32,
    ) -> bool {
        heading(ui, "Pesquisar em abas, arquivos e catálogo");
        ui.weak("Busca literal nas abas SQL e nos scripts de objetos abertos neste perfil. Se escolher uma pasta, também pesquisa arquivos .sql UTF-8 nas subpastas.");
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.results = Some(result);
            self.pending = None;
        }
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            let mut go = false;
            ui.horizontal_wrapped(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.needle)
                        .hint_text("Texto ou referência ao objeto")
                        .desired_width(340.),
                );
                go = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let toggle = ui.checkbox(&mut self.case_sensitive, "Diferenciar maiúsculas");
                if edit.changed() || toggle.changed() {
                    self.results = None;
                }
                go |= ui.button("Pesquisar localmente").clicked();
            });
            ui.horizontal(|ui| {
                if ui.button("Escolher pasta…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder()
                {
                    self.folder = Some(dir);
                    self.results = None;
                }
                if self.folder.is_some() && ui.button("Só abas").clicked() {
                    self.folder = None;
                    self.results = None;
                }
                if let Some(dir) = &self.folder {
                    ui.add(egui::Label::new(dir.display().to_string()).truncate());
                }
            });
            if go {
                let query = match ProjectSearch::new(&self.needle, self.case_sensitive) {
                    Ok(query) => query,
                    Err(e) => {
                        self.results = Some(Err(e));
                        return;
                    }
                };
                let tabs = app
                    .tabs
                    .iter()
                    .filter(|t| t.connection == connection && t.script_editor() && !t.detached)
                    .map(|t| Source {
                        tab: Some(t.id),
                        path: t.path.clone(),
                        label: t.display_name().into(),
                        sql: t.editor.text.snapshot(),
                    })
                    .collect();
                let dir = self.folder.clone();
                let cancel = Arc::clone(&self.cancelled);
                self.pending = Some(Job::start(ui.ctx(), move || find(query, tabs, dir, cancel)));
                self.results = None;
            }
        });
        if let Some(c) = app.connection(connection) {
            let engine = c.profile.engine;
            let legacy = c
                .live
                .as_ref()
                .map_or(c.profile.oracle_legacy, |l| l.catalog.oracle_legacy);
            ui.separator();
            let mut open = false;
            ui.horizontal_wrapped(|ui| {
                open = ui
                    .add_enabled(
                        !self.needle.trim().is_empty(),
                        egui::Button::new("Abrir SQL de busca no catálogo"),
                    )
                    .clicked();
                ui.weak("Cria uma consulta para revisão. O texto digitado ficará no SQL.");
            });
            ui.weak(match engine {
                database::Engine::PostgreSql=>"Rotinas, views, materialized views e triggers visíveis em todos os schemas com acesso.",
                database::Engine::MySql=>"Definições de views, rotinas, triggers e eventos visíveis no banco ativo.",
                database::Engine::SqlServer=>"Definições de views, rotinas e triggers acessíveis no banco ativo. Módulos criptografados não exibem a definição.",
                database::Engine::Oracle if legacy=>"Busca por linha em ALL_SOURCE, incluindo packages, tipos e triggers. Views não disponíveis nesta versão.",
                database::Engine::Oracle=>"Busca por linha em ALL_SOURCE e nos primeiros 4.000 caracteres de views visíveis em ALL_VIEWS.",
            });
            if open {
                match super::catalog::search_sql(engine, legacy, &self.needle, self.case_sensitive)
                {
                    Ok(sql) => {
                        let t = app.push_tab("Busca no catálogo".into(), sql, connection, None);
                        t.mark_generated();
                        let id = t.id;
                        app.focus_tab(Some(id));
                        return true;
                    }
                    Err(e) => self.results = Some(Err(e)),
                }
            }
        }
        if self.pending.is_some() {
            ui.spinner();
            ui.weak("Pesquisar em segundo plano. Feche para interromper.");
        }
        let mut close = false;
        match &self.results {
            Some(Ok(out)) => {
                ui.weak(format!(
                    "{} linhas encontradas · {} fontes lidas · {} ignoradas{}",
                    out.hits.len(),
                    out.count,
                    out.skipped,
                    if out.partial {
                        " · Resultado parcial"
                    } else {
                        ""
                    }
                ));
                egui::ScrollArea::vertical().max_height(max).show(ui, |ui| {
                    for (i, hit) in out.hits.iter().enumerate() {
                        ui.push_id(i, |ui| {
                            ui.horizontal(|ui| {
                                if ui.button("Abrir").clicked() {
                                    app.notice = app.reveal_hit(connection, hit).err();
                                    close = true;
                                }
                                ui.add(
                                    egui::Label::new(format!(
                                        "{} · Linha {} · {}",
                                        hit.source.label, hit.line, hit.preview
                                    ))
                                    .truncate(),
                                )
                                .on_hover_text(&hit.preview);
                            });
                        });
                    }
                });
            }
            Some(Err(e)) => {
                ui.colored_label(ui::palette(ui).danger, e);
            }
            None => {}
        }
        ui.weak("Limites de 300 linhas, 12.000 entradas, 4 MiB por fonte e 48 MiB no total. Abrir usa a versão encontrada na busca.");
        close
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_prefers_open_buffers_and_never_executes_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("app");
        fs::create_dir(&dir).unwrap();
        let on_disk = dir.join("loaded.SQL");
        fs::write(&on_disk, "select 1").unwrap();
        fs::write(dir.join("other.sql"), "-- início\nselect 2;").unwrap();
        fs::write(dir.join("broken.sql"), [0xff]).unwrap();
        fs::write(dir.join("ignored.md"), "select 3").unwrap();
        let tab = Source {
            tab: Some(1),
            path: Some(on_disk),
            label: "aba".into(),
            sql: Arc::new("select 42".into()),
        };
        let found = find(
            ProjectSearch::new("select", false).unwrap(),
            vec![tab],
            Some(dir),
            Arc::default(),
        )
        .unwrap();
        assert_eq!((found.count, found.skipped, found.hits.len()), (2, 1, 2));
        assert_eq!(found.hits[0].preview, "select 42");
        let mut app = App::new(&Default::default(), Ok(Default::default()));
        app.new_tab(None, "origem".into(), None);
        let id = app.active;
        app.reveal_hit(None, &found.hits[1]).unwrap();
        assert_ne!(app.active, id);
        assert_eq!(app.tab().unwrap().editor.selection_indices(), [10, 16]);
        assert!(app.history.is_empty() && app.connections.is_empty());
        assert_eq!(app.query_locations[0].0, id.unwrap());
    }
}
