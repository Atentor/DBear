//! Bounded CSV export. Keep disk I/O off the UI thread. Hand the existing grid
//! to the writer while the progress dialog is open and fetch one page at a time.
//! A SQL editor statement is never executed again to complete an export.
use super::*;
use data_grid::{CsvScope, TransferFormat};
use std::{
    io::{self, BufWriter, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};
use theme::{Icon, bold};
use ui::{Kind, action};

#[derive(Default)]
struct Progress {
    rows: AtomicUsize,
    cancelled: AtomicBool,
}

impl Progress {
    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(io::Error::other(
                "Exportação cancelada. O destino foi preservado.",
            ))
        } else {
            Ok(())
        }
    }
}

struct Source {
    grid: DataGrid,
    result: QueryResult,
    set: usize,
    report_at: Option<Instant>,
}

impl Source {
    fn take(tab: &mut Tab) -> Self {
        if let Some(center) = &mut tab.admin {
            // Move exactly the displayed collection. A report has no cursor to resume.
            return Self {
                grid: std::mem::take(&mut center.grid),
                result: QueryResult {
                    sets: vec![center.data.take().unwrap()],
                    ..Default::default()
                },
                set: 0,
                report_at: center.updated,
            };
        }
        let Output::Finished(result) =
            std::mem::replace(&mut tab.output, Output::Running(Instant::now()))
        else {
            unreachable!()
        };
        Self {
            result,
            grid: std::mem::take(&mut tab.grid),
            set: tab.set,
            report_at: None,
        }
    }

    fn restore(mut self, tab: &mut Tab) -> Option<&mut DataGrid> {
        if let Some(at) = self.report_at {
            let center = tab.admin.as_mut()?;
            // A reconnect or a different report invalidates the previous collection.
            if center.updated != Some(at) || center.data.is_some() {
                return None;
            }
            center.data = self.result.sets.pop();
            center.grid = self.grid;
            return Some(&mut center.grid);
        }
        tab.output = Output::Finished(self.result);
        tab.grid = self.grid;
        Some(&mut tab.grid)
    }
}

type Page = Result<QueryResult, String>;

struct Writer {
    format: TransferFormat,
    header: bool,
    ctx: egui::Context,
    scope: CsvScope,
    table_sql: Option<String>,
    progress: Arc<Progress>,
    request: mpsc::SyncSender<Command>,
    response: mpsc::Receiver<Page>,
}

impl Writer {
    fn fetch(&self, command: Command) -> io::Result<QueryResult> {
        self.progress.check()?;
        self.request
            .send(command)
            .map_err(|_| io::Error::other("Sessão encerrada."))?;
        // The UI can sleep while we write. Wake it only after publishing the
        // next command so that the next page never waits for a progress tick.
        self.ctx.request_repaint();
        let result = self
            .response
            .recv()
            .map_err(|_| io::Error::other("Sessão encerrada."))?;
        self.progress.check()?;
        let result = result.map_err(io::Error::other)?;
        if result.truncated || result.sets.len() != 1 || result.pending_lobs.is_some() {
            return Err(io::Error::other(format!(
                "O servidor retornou um lote parcial. Restrinja a consulta. {}",
                result.notices
            )));
        }
        Ok(result)
    }

    fn save(&mut self, source: &mut Source, path: &Path) -> io::Result<()> {
        self.progress.check()?;
        if source.result.pending_lobs.is_some() {
            return Err(io::Error::other(
                "Carregue os LOBs antes de exportar a grade.",
            ));
        }
        let set = source.result.sets.get(source.set).ok_or_else(|| {
            io::Error::other("Resultado indisponível. Execute a consulta novamente.")
        })?;
        if self.scope == CsvScope::All
            && self.table_sql.is_none()
            && (source.result.truncated
                || source.result.sets.len() != 1
                || source
                    .result
                    .cursor
                    .as_ref()
                    .is_none_or(|c| c.lease.is_closed()))
        {
            return Err(io::Error::other(
                "O resultado está incompleto ou o cursor encerrou. Execute a consulta novamente.",
            ));
        }
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
        let mut out = BufWriter::with_capacity(128 * 1024, &mut file);
        let progress = || {
            self.progress.rows.fetch_add(1, Ordering::Relaxed);
            self.progress.check()
        };
        let mut header = self.header;
        let mut command = if let Some(sql) = self.table_sql.take() {
            Some(Command::GridQuery(sql))
        } else {
            source
                .grid
                .write_rows(set, self.scope, self.format, header, &mut out, progress)?;
            header = false;
            if self.scope == CsvScope::All {
                let cursor = source.result.cursor.take().ok_or_else(|| {
                    io::Error::other("Cursor encerrado. Execute a consulta novamente.")
                })?;
                source.result.truncated = true;
                source.result.notices.push_str("\nO restante do cursor foi destinado à exportação. Execute a consulta novamente para voltar a paginar.");
                Some(Command::FetchExportBatch(cursor))
            } else {
                None
            }
        };
        while let Some(next) = command {
            let page = self.fetch(next)?;
            let rows = &page.sets[0];
            if rows.columns != set.columns {
                return Err(io::Error::other(
                    "A estrutura das colunas mudou. Atualize a grade.",
                ));
            }
            source
                .grid
                .write_rows(rows, CsvScope::All, self.format, header, &mut out, progress)?;
            header = false;
            command = page.cursor.map(Command::FetchExportBatch);
        }
        out.flush()?;
        drop(out);
        file.as_file().sync_all()?;
        self.progress.check()?;
        file.persist(path)?;
        Ok(())
    }
}

struct Job {
    progress: Arc<Progress>,
    request: mpsc::Receiver<Command>,
    response: mpsc::Sender<Page>,
    finished: mpsc::Receiver<(Source, io::Result<()>)>,
    fetching: bool,
}

pub struct Export {
    tab: Id,
    scope: CsvScope,
    job: Option<Job>,
    format: TransferFormat,
    header: bool,
}

impl Export {
    pub(super) fn for_tab(&self, id: Id) -> bool {
        self.tab == id
    }
    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    fn start(&mut self, tab: &mut Tab, path: PathBuf, ctx: &egui::Context) -> Result<(), String> {
        let ready = match &tab.admin {
            Some(c) => self.scope != CsvScope::All && c.can_export(),
            None => matches!(tab.output, Output::Finished(_)),
        };
        if tab.id != self.tab || tab.running() || !ready {
            return Err("Aguarde a consulta terminar e tente novamente.".into());
        }
        let (request, incoming) = mpsc::sync_channel(1);
        let (response, pages) = mpsc::channel();
        let (input, source) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let progress = Arc::new(Progress::default());
        let mut writer = Writer {
            format: self.format,
            header: self.header,
            ctx: ctx.clone(),
            scope: self.scope,
            table_sql: tab
                .object
                .as_ref()
                .filter(|o| self.scope == CsvScope::All && o.data_page())
                .map(|o| o.data_sql(None)),
            progress: progress.clone(),
            request,
            response: pages,
        };
        // Start the worker before transferring any pending user edits.
        std::thread::Builder::new()
            .name("dbear-csv".into())
            .spawn(move || {
                if let Ok(mut state) = source.recv() {
                    let result = writer.save(&mut state, &path);
                    if done.send((state, result)).is_ok() {
                        writer.ctx.request_repaint();
                    }
                }
            })
            .map_err(|e| format!("Falha ao iniciar a exportação. {e}"))?;

        if let Err(e) = input.send(Source::take(tab)) {
            e.0.restore(tab);
            return Err("Falha ao iniciar a exportação.".into());
        }
        self.job = Some(Job {
            progress,
            request: incoming,
            response,
            finished,
            fetching: false,
        });
        Ok(())
    }

    pub(super) fn receive(&mut self, live: &mut Live, event: &mut Event) -> bool {
        let Some(job) = &mut self.job else {
            return false;
        };
        if !job.fetching || live.running != Some(self.tab) {
            return false;
        }
        let page = match event {
            Event::Finished(result) => Ok(std::mem::take(result)),
            Event::Error(error) | Event::Disconnected(error) => Err(error.clone()),
            _ => return false,
        };
        if !page.as_ref().is_ok_and(|page| page.cursor.is_some()) {
            live.activity.inspect_after_refresh = true;
        }
        live.running = None;
        job.fetching = false;
        let _ = job.response.send(page);
        !matches!(event, Event::Disconnected(_))
    }

    fn step(&mut self, tab: &mut Tab, mut live: Option<&mut Live>, cancel: bool) -> bool {
        let job = self.job.as_mut().unwrap();
        if cancel
            && !job.progress.cancelled.swap(true, Ordering::Relaxed)
            && job.fetching
            && let Some(live) = &live
            && live.running == Some(self.tab)
            // Cancelling a SQL statement could abort a user's transaction.
            // In that case drain this page and discard it before closing the cursor.
            && live.activity.transaction == Transaction::Idle
        {
            live.session.cancel();
        }
        if let Ok(command) = job.request.try_recv() {
            let request = (|| {
                job.progress.check().map_err(|e| e.to_string())?;
                let live = live.as_mut().ok_or("A conexão foi encerrada.")?;
                if live.busy() {
                    return Err("A sessão está ocupada. Exportação interrompida.".to_owned());
                }
                if matches!(command, Command::TableData(_) | Command::GridQuery(_)) {
                    live.session
                        .send_scoped(&live.info.context, command, None)?;
                } else {
                    live.session.send(command)?;
                }
                live.running = Some(self.tab);
                job.fetching = true;
                Ok(())
            })();
            if let Err(error) = request {
                let _ = job.response.send(Err(error));
            }
        }
        match job.finished.try_recv() {
            Ok((state, result)) => {
                if let Some(grid) = state.restore(tab) {
                    match result {
                        Ok(()) => grid.exported(job.progress.rows.load(Ordering::Relaxed)),
                        Err(err) => grid.failed(format!("Arquivo não salvo. {err}"), false),
                    }
                }
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(center) = &mut tab.admin {
                    center.request();
                } else {
                    tab.output = Output::Error("Falha interna ao exportar o arquivo.".into());
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }
}

impl App {
    pub(super) fn begin_export(&mut self, scope: CsvScope) {
        let Some(tab) = self.tab() else { return };
        if tab
            .admin
            .as_ref()
            .is_some_and(|c| !c.can_export() || scope == CsvScope::All)
        {
            self.notice =
                Some("Exportação indisponível para este relatório ou coleta em andamento.".into());
        } else if matches!(&tab.output, Output::Finished(result) if result.pending_lobs.is_some()) {
            self.notice = Some("Carregue os LOBs antes de exportar a grade.".into());
        } else if tab.running() {
            self.notice = Some("Aguarde a leitura terminar antes de exportar a grade.".into());
        } else {
            self.dialog = Some(Dialog::Export(Box::new(Export {
                format: TransferFormat::Csv,
                header: true,
                tab: tab.id,
                scope,
                job: None,
            })));
        }
    }

    pub(crate) fn export_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Export(mut export)) = self.dialog.take() else {
            return;
        };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == export.tab) else {
            return;
        };
        let connection = self
            .connections
            .iter_mut()
            .find(|c| Some(c.id) == tab.connection);
        let accent = connection.as_ref().and_then(|c| c.profile.accent);
        let live = connection.and_then(|c| c.live.as_mut());
        let id = egui::Id::unique("csv-export");
        if let Some(job) = &export.job {
            let mut cancel = false;
            let modal = ui::dialog(ctx, id, 410., |ui| {
                theme::color_profile(ui, accent);
                ui.horizontal(|ui| {
                    ui::busy(ui);
                    ui.label(format!(
                        "Exportando · {} linhas",
                        job.progress.rows.load(Ordering::Relaxed)
                    ));
                    if job.progress.cancelled.load(Ordering::Relaxed) {
                        ui.label("Cancelando…");
                    } else {
                        cancel = action(ui, Icon::X, "Cancelar", Kind::Plain).clicked();
                    }
                });
            });
            if export.step(tab, live, cancel || modal.should_close()) {
                ctx.request_repaint();
                return;
            }
            // The database and the writer both signal completion. Only the
            // secondary row counter needs periodic refresh during disk writes.
            if export.job.as_ref().is_some_and(|job| !job.fetching) {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        } else {
            let table = tab.object.as_ref().is_some_and(|o| o.data_page());
            let (grid, set, all) = if let Some(center) = &mut tab.admin {
                if !center.can_export() {
                    return;
                }
                (&mut center.grid, center.data.as_ref().unwrap(), false)
            } else {
                let Output::Finished(result) = &tab.output else {
                    return;
                };
                let all = live.as_ref().is_some_and(|l| !l.busy())
                    && (table
                        || result.sets.len() == 1
                            && result.cursor.as_ref().is_some_and(|c| !c.lease.is_closed())
                            && !result.truncated)
                    && !tab.grid.dirty();
                let Some(set) = result.sets.get(tab.set) else {
                    return;
                };
                (&mut tab.grid, set, all)
            };
            let mut save = false;
            let modal = ui::dialog(ctx, id, 460., |ui| {
                theme::color_profile(ui, accent);
                ui.label(egui::RichText::new("Exportar dados").font(bold(19.)));
                export.format.picker(ui);
                ui.collapsing(format!("Colunas mascaradas neste resultado ({})", grid.masked_count()), |ui| {
                    ui.label("Substitui valores por **** na cópia e na exportação. NULL é preservado. Os dados da grade continuam visíveis.");
                    egui::ScrollArea::vertical().max_height(120.).show(ui, |ui| {
                        for (i, name) in set.columns.iter().enumerate() {
                            grid.mask_checkbox(ui, i, &format!("{} · {name}", i + 1));
                        }
                    });
                });
                if export.format == TransferFormat::JsonLines {
                    ui.label("Um objeto JSON por linha. Os valores seguem como texto ou null para preservar a precisão.");
                } else {
                    ui.checkbox(&mut export.header, "Incluir cabeçalho");
                    ui.label("UTF-8 · campo vazio para NULL e aspas duplas para texto vazio.");
                }
                if export.scope == CsvScope::Selection {
                    ui.label(format!(
                        "Seleção da grade · {} linhas",
                        grid.csv_count(CsvScope::Selection)
                    ));
                } else {
                    ui.radio_value(
                        &mut export.scope,
                        CsvScope::Visible,
                        format!(
                            "Linhas visíveis no filtro atual ({})",
                            grid.csv_count(CsvScope::Visible)
                        ),
                    );
                    if all {
                        let label = if table {
                            "Resultado do objeto desde o início, com filtros do servidor"
                        } else {
                            "Toda a consulta, incluindo os próximos lotes"
                        };
                        ui.radio_value(&mut export.scope, CsvScope::All, label);
                    } else {
                        export.scope = CsvScope::Visible;
                    }
                    if export.scope == CsvScope::All {
                        ui.label(if table {
                            "Um novo SELECT lerá o objeto com os critérios do servidor, sem aplicar filtros e ordem locais. Isso encerra outros cursores de leitura da sessão."
                        } else {
                            "O arquivo seguirá a ordem do servidor, sem filtro local. O cursor será consumido e a grade manterá as linhas já carregadas."
                        });
                    } else {
                        ui.label("Somente as linhas carregadas, na ordem exibida. A rolagem da grade não altera o escopo.");
                    }
                }
                if grid.dirty() {
                    ui.label(
                        "A grade contém alterações pendentes. O arquivo usará os valores exibidos.",
                    );
                }
                ui.separator();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    save = action(ui, Icon::Download, "Escolher arquivo", Kind::Primary).clicked();
                    if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                        ui.close();
                    }
                });
            });
            if modal.should_close() {
                return;
            }
            if save
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Dados", &[export.format.extension()])
                    .set_file_name(format!("resultado.{}", export.format.extension()))
                    .save_file()
            {
                if let Err(err) = export.start(tab, path, ctx) {
                    self.notice = Some(err);
                    return;
                }
                ctx.request_repaint();
            }
        }
        self.dialog = Some(Dialog::Export(export));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{ReadBudget, TlsMode};
    use std::{env, fs, io::BufRead};

    #[test]
    fn page_request_wakes_ui_before_waiting_for_reply() {
        let ctx = egui::Context::default();
        let (wake, wakes) = mpsc::channel();
        ctx.set_repaint_observer(move |info| {
            let _ = wake.send(info.delay);
        });
        let (request, incoming) = mpsc::sync_channel(1);
        let (reply, response) = mpsc::channel();
        let writer = Writer {
            format: TransferFormat::Csv,
            header: true,
            ctx,
            scope: CsvScope::All,
            table_sql: None,
            progress: Arc::default(),
            request,
            response,
        };
        let worker =
            std::thread::spawn(move || writer.fetch(Command::GridQuery("SELECT 1".into())));
        assert_eq!(
            wakes.recv_timeout(Duration::from_secs(5)).unwrap(),
            Duration::ZERO
        );
        assert!(matches!(incoming.try_recv(), Ok(Command::GridQuery(_))));
        reply.send(Err("fim".into())).unwrap();
        assert_eq!(worker.join().unwrap().unwrap_err().to_string(), "fim");
    }

    #[test]
    fn writer_completion_wakes_ui_and_returns_the_original_result() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(Settings::default()));
        app.new_tab(None, String::new(), None);
        let tab = app.tab_mut().unwrap();
        let set = database::ResultSet {
            columns: vec!["nome".into()],
            rows: vec![vec![Some("Café".into())]],
            ..Default::default()
        };
        ctx.run_ui(Default::default(), |ui| tab.grid.show(ui, &set))
            .drop_without_applying_deltas();
        tab.output = Output::Finished(QueryResult {
            sets: vec![set],
            ..Default::default()
        });
        let mut export = Export {
            tab: tab.id,
            format: TransferFormat::Csv,
            header: true,
            scope: CsvScope::Visible,
            job: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("visible.csv");
        let (wake, wakes) = mpsc::channel();
        ctx.set_repaint_observer(move |info| {
            let _ = wake.send(info.delay);
        });
        export.start(tab, path.clone(), &ctx).unwrap();
        assert_eq!(
            wakes.recv_timeout(Duration::from_secs(5)).unwrap(),
            Duration::ZERO
        );
        assert!(export.step(tab, None, false));
        assert_eq!(result(tab).sets[0].rows[0][0].as_deref(), Some("Café"));
        assert_eq!(fs::read_to_string(path).unwrap(), "nome\r\nCafé\r\n");
    }

    #[test]
    fn report_export_uses_the_grid_and_restores_only_the_original_collection() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(Settings::default()));
        app.new_tab(None, String::new(), None);
        let tab = app.tab_mut().unwrap();
        tab.admin = Some(Box::default());
        let c = tab.admin.as_mut().unwrap();
        c.updated = Some(Instant::now());
        c.data = Some(database::ResultSet {
            columns: vec!["Tabela".into()],
            rows: ["itens_pedido", "pedidos", "clientes"]
                .map(|s| vec![Some(s.into())])
                .to_vec(),
            ..Default::default()
        });
        c.grid.set_report_filter(Some(0), "pedidos", true);
        ctx.run_ui(Default::default(), |ui| {
            c.grid.report_filter(ui, c.data.as_ref().unwrap());
        })
        .drop_without_applying_deltas();
        assert_eq!(c.grid.visible_count(), 1);
        assert!(c.grid.select_report_row(1));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pedidos.csv");
        for scope in [CsvScope::Visible, CsvScope::Selection] {
            app.begin_export(scope);
            let Some(Dialog::Export(mut export)) = app.dialog.take() else {
                panic!("expected export")
            };
            let tab = app.tab_mut().unwrap();
            export.start(tab, path.clone(), &ctx).unwrap();
            let start = Instant::now();
            while !export.step(tab, None, false) {
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::yield_now();
            }
            let center = tab.admin.as_ref().unwrap();
            assert_eq!(center.grid.selected_row(), Some(1));
            assert_eq!(center.data.as_ref().unwrap().rows.len(), 3);
            assert_eq!(fs::read_to_string(&path).unwrap(), "Tabela\r\npedidos\r\n");
        }
        let tab = app.tab_mut().unwrap();
        let source = Source::take(tab);
        tab.admin = Some(Box::default());
        assert!(source.restore(tab).is_none());
        assert!(tab.admin.as_ref().unwrap().data.is_none());
    }

    fn result(tab: &Tab) -> &QueryResult {
        match &tab.output {
            Output::Finished(result) => result,
            Output::Error(err) => panic!("{err}"),
            _ => panic!("expected a result"),
        }
    }

    fn wait(app: &mut App) {
        let started = Instant::now();
        loop {
            app.poll();
            assert!(app.notice.is_none(), "{:?}", app.notice);
            if app.connections[0].live.as_ref().is_some_and(|l| !l.busy())
                && app.tabs.iter().all(|t| !t.running())
            {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn export(app: &mut App, path: &Path, cancel: bool) -> usize {
        let mut export = Export {
            tab: app.tab().unwrap().id,
            format: TransferFormat::Csv,
            header: true,
            scope: CsvScope::All,
            job: None,
        };
        let ctx = app.ctx.clone();
        export
            .start(app.tab_mut().unwrap(), path.to_owned(), &ctx)
            .unwrap();
        let started = Instant::now();
        loop {
            let job = export.job.as_ref().unwrap();
            let n = job.progress.rows.load(Ordering::Relaxed);
            let tab = app.tabs.iter_mut().find(|t| t.id == export.tab).unwrap();
            if export.step(tab, app.connections[0].live.as_mut(), cancel && n >= 1000) {
                return export.job.unwrap().progress.rows.load(Ordering::Relaxed);
            }
            app.dialog = Some(Dialog::Export(Box::new(export)));
            app.poll();
            assert!(app.notice.is_none(), "{:?}", app.notice);
            assert!(!app.request_exit());
            let Some(Dialog::Export(state)) = app.dialog.take() else {
                panic!("missing progress")
            };
            export = *state;
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "Requires DBEAR_MSSQL_PORT and DBEAR_MSSQL_PASSWORD on a disposable loopback SQL Server"]
    fn mssql_csv_pages_preserve_unicode_and_do_not_reexecute_sql() {
        let profile = Profile {
            engine: database::Engine::SqlServer,
            host: "127.0.0.1".into(),
            port: env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
            database: "dbear".into(),
            user: "sa".into(),
            tls: TlsMode::Require,
            ..Default::default()
        };
        let mut app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting = Some(Session::connect(
            profile,
            env::var("DBEAR_MSSQL_PASSWORD").unwrap(),
            || {},
        ));
        wait(&mut app);
        app.new_tab(
            None,
            "SELECT TOP (3234) ROW_NUMBER() OVER (ORDER BY a.object_id,b.object_id) AS id,
            N'Belém, PA' AS city, NEWID() AS nonce
            FROM sys.all_objects AS a CROSS JOIN sys.all_objects AS b ORDER BY id;"
                .into(),
            Some(0),
        );
        app.execute(false);
        wait(&mut app);
        let initial = result(app.tab().unwrap());
        let first = initial.sets[0].rows[0][2].clone().unwrap();
        assert_eq!(initial.sets[0].rows.len(), 100);
        assert!(initial.cursor.is_some());
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("sqlserver.csv");
        assert_eq!(export(&mut app, &csv, false), 3234);
        let data = fs::read_to_string(&csv).unwrap();
        let mut lines = data.lines();
        assert_eq!(lines.next(), Some("id,city,nonce"));
        assert_eq!(lines.next().unwrap(), format!("1,\"Belém, PA\",{first}"));
        for id in 2..=3234 {
            assert!(
                lines
                    .next()
                    .unwrap()
                    .starts_with(&format!("{id},\"Belém, PA\","))
            );
        }
        assert!(lines.next().is_none());
        assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 100);
        app.execute(false);
        wait(&mut app);
        assert!(export(&mut app, &csv, true) < 3234);
        assert_eq!(fs::read_to_string(&csv).unwrap(), data);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        let remaining = result(app.tab().unwrap());
        assert!(remaining.cursor.is_none() && remaining.truncated);
        assert_eq!(remaining.sets[0].rows.len(), 100);
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
    fn postgres_editor_csv_and_bounded_grid() {
        let var = |k| env::var(k).unwrap();
        let profile = Profile {
            host: var("PGHOST"),
            port: var("PGPORT").parse().unwrap(),
            database: var("PGDATABASE"),
            user: var("PGUSER"),
            tls: TlsMode::Disable,
            ..Default::default()
        };
        assert_eq!(profile.host, "127.0.0.1");
        assert_eq!(var("PGSSLMODE"), "disable");
        let mut app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
        wait(&mut app);
        let name = format!("dbear_volume_{}", std::process::id());
        let sql = format!("SELECT * FROM public.{name} ORDER BY id");
        app.new_tab(None,format!("BEGIN; CREATE TABLE public.{name} AS SELECT n AS id, repeat('x',768) AS note, n::numeric(10,2) AS amount FROM generate_series(1,100000) n"),Some(0));
        app.tab_mut().unwrap().refresh_after_success = true;
        app.execute(true);
        wait(&mut app);
        result(app.tab().unwrap());
        let catalog = &app.connections[0].live.as_ref().unwrap().catalog;
        let oid = catalog
            .schemas
            .iter()
            .find(|s| s.name == "public")
            .unwrap()
            .objects
            .iter()
            .find(|t| t.name == name)
            .unwrap()
            .oid;
        let spec = explorer::ObjectSpec::relation(catalog, oid).unwrap();
        app.open_object(0, spec, Some("Dados"));
        wait(&mut app);
        assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 200);
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("rows.csv");
        fs::write(&csv, "prior file").unwrap();
        let n = export(&mut app, &csv, true);
        assert!((1000..100000).contains(&n));
        assert_eq!(fs::read_to_string(&csv).unwrap(), "prior file");
        assert_eq!(export(&mut app, &csv, false), 100000);
        assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 200);
        let lines = || {
            io::BufReader::new(fs::File::open(&csv).unwrap())
                .lines()
                .map_while(Result::ok)
                .count()
        };
        assert_eq!(lines(), 100001);
        assert!(fs::metadata(&csv).unwrap().len() > 64 * 1024 * 1024);
        let verify_rows = |ordered: bool| {
            let mut records = io::BufReader::new(fs::File::open(&csv).unwrap()).lines();
            assert_eq!(records.next().unwrap().unwrap(), "id,note,amount");
            let payload = "x".repeat(768);
            let mut seen = vec![false; 100001];
            for position in 1..=100_000 {
                let record = records.next().unwrap().unwrap();
                let id: usize = record.split_once(',').unwrap().0.parse().unwrap();
                assert!((1..=100_000).contains(&id) && !seen[id]);
                seen[id] = true;
                if ordered {
                    assert_eq!(id, position);
                }
                assert_eq!(record, format!("{id},{payload},{id}.00"));
            }
            assert!(records.next().is_none());
        };
        verify_rows(false);
        app.new_tab(None, sql, Some(0));
        app.execute(false);
        wait(&mut app);
        assert_eq!(
            result(app.tab().unwrap()).sets[0].column_types[2],
            "numeric"
        );
        assert_eq!(export(&mut app, &csv, false), 100000);
        assert_eq!(lines(), 100001);
        verify_rows(true);
        assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 100);
        app.execute(false);
        wait(&mut app);
        app.tab_mut().unwrap().fetch = Some(Fetch::All);
        wait(&mut app);
        let loaded = result(app.tab().unwrap());
        assert!(loaded.cursor.is_none());
        assert!(loaded.budget.bytes() <= ReadBudget::query_limit());
        assert_eq!(loaded.truncated, loaded.sets[0].rows.len() < 100000);
        if ReadBudget::query_limit() < 76_800_000 {
            assert!(loaded.truncated && loaded.notices.contains("memória"));
        }
        println!(
            "{} rows retained, {} bytes of {} bytes. Complete CSV {} bytes",
            loaded.sets[0].rows.len(),
            loaded.budget.bytes(),
            ReadBudget::query_limit(),
            fs::metadata(&csv).unwrap().len()
        );
    }
}
