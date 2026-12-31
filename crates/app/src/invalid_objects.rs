use crate::model::{App, Connection, Id, Tab, target_kind};
use dbear_oracle::invalid::{self, CompileStatus, Object, Output, Request, Source};
use egui::{Align, Frame, Layout, Panel, RichText, ScrollArea, Sense, Ui, vec2};
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc::{self, Receiver, TryRecvError},
};
use theme::{Icon, bold};
use ui::{Kind, action, bar, palette};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    List,
    Recompile,
    Source,
}

struct Pending {
    operation: Operation,
    events: Receiver<WorkerEvent>,
    total: usize,
}

enum WorkerEvent {
    Progress(i64, CompileStatus),
    Finished(Result<Output, String>),
}

#[derive(Default)]
enum RowState {
    #[default]
    Invalid,
    Waiting,
    Reported(CompileStatus),
    Unconfirmed,
}

impl RowState {
    fn reason(&self) -> Option<&str> {
        match self {
            Self::Reported(CompileStatus::Invalid(detail) | CompileStatus::Unavailable(detail)) => {
                Some(detail)
            }
            _ => None,
        }
    }

    fn can_recompile(&self) -> bool {
        !matches!(
            self,
            Self::Reported(CompileStatus::Valid | CompileStatus::Unavailable(_))
        )
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Invalid => "Inválido",
            Self::Waiting => "Aguardando",
            Self::Reported(CompileStatus::Running) => "Recompilando…",
            Self::Reported(CompileStatus::Valid) => "Válido",
            Self::Reported(CompileStatus::Invalid(_)) => "Com erro",
            Self::Reported(CompileStatus::Unavailable(_)) => "Indisponível",
            Self::Unconfirmed => "Sem confirmação",
        }
    }
}

struct Row {
    object: Object,
    state: RowState,
}

enum ViewAction {
    Request(Request),
    GenerateDdl(String),
}

#[derive(Default)]
struct RowSelection {
    current: Option<i64>,
    anchor: Option<usize>,
    ids: HashSet<i64>,
}

impl RowSelection {
    fn select_only(&mut self, index: usize, id: i64) {
        self.current = Some(id);
        self.anchor = Some(index);
        self.ids.clear();
        self.ids.insert(id);
    }

    fn click(&mut self, rows: &[Row], index: usize, modifiers: egui::Modifiers) {
        let id = rows[index].object.id;
        if modifiers.shift
            && let Some(anchor) = self.anchor
        {
            if !modifiers.command {
                self.ids.clear();
            }
            self.ids.extend(
                rows[anchor.min(index)..=anchor.max(index)]
                    .iter()
                    .map(|row| row.object.id),
            );
        } else if modifiers.command {
            if !self.ids.remove(&id) {
                self.ids.insert(id);
            }
            self.anchor = Some(index);
        } else {
            self.select_only(index, id);
        }
        self.current = Some(id);
    }
}

#[derive(Default)]
pub(crate) struct InvalidObjects {
    context: Option<Result<database::OracleContext, String>>,
    rows: Option<Vec<Row>>,
    indices: HashMap<i64, usize>,
    reveal: Option<usize>,
    refresh_after_connect: bool,
    selection: RowSelection,
    messages: Vec<(usize, String)>,
    error: Option<String>,
    pending: Option<Pending>,
    source: Option<Source>,
    confirm: bool,
}

impl InvalidObjects {
    fn recompiling(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|job| job.operation == Operation::Recompile)
    }

    fn start(&mut self, conn: &Connection, request: Request, ctx: &egui::Context) {
        if conn.profile.read_only && matches!(request, Request::Recompile(_)) {
            self.error = Some(crate::model::admin::READ_ONLY.into());
            return;
        }
        if self.pending.is_some() {
            return;
        }
        let (operation, total) = match &request {
            Request::List => (Operation::List, 0),
            Request::Recompile(objects) => (Operation::Recompile, objects.len()),
            Request::Source(_) => (Operation::Source, 0),
        };
        let Some(live) = &conn.live else { return };
        if self.context != live.oracle_context {
            *self = Self {
                context: live.oracle_context.clone(),
                ..Default::default()
            };
            if operation != Operation::List {
                self.error = Some("O contexto Oracle mudou. Atualize a lista.".into());
                return;
            }
        }
        let context = match self.context.clone().transpose() {
            Ok(context) => context,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let profile = conn.worker_profile();
        let password = match conn.password_source() {
            Ok(load) => load,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let (send, events) = mpsc::channel();
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("dbear-oracle-invalid".into())
            .spawn(move || {
                let run = || {
                    invalid::run_with_progress(
                        &profile,
                        password()?.as_str(),
                        context,
                        request,
                        |id, state| {
                            let _ = send.send(WorkerEvent::Progress(id, state));
                            ctx.request_repaint();
                        },
                    )
                };
                let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
                    .unwrap_or_else(|_| Err("A tarefa Oracle foi interrompida.".into()));
                let _ = send.send(WorkerEvent::Finished(response));
                ctx.request_repaint();
            });
        match worker {
            Ok(_) => {
                self.error = None;
                if operation == Operation::Recompile {
                    self.messages.clear();
                    for row in self
                        .rows
                        .iter_mut()
                        .flatten()
                        .filter(|r| r.state.can_recompile())
                    {
                        row.state = RowState::Waiting;
                    }
                }
                self.pending = Some(Pending {
                    operation,
                    events,
                    total,
                });
            }
            Err(error) => self.error = Some(format!("Falha ao iniciar a tarefa Oracle. {error}")),
        }
    }

    fn replace_rows(&mut self, rows: Vec<Object>) {
        self.messages.clear();
        self.indices = rows
            .iter()
            .enumerate()
            .map(|(index, obj)| (obj.id, index))
            .collect();
        self.selection
            .ids
            .retain(|id| self.indices.contains_key(id));
        self.selection.current = self
            .selection
            .current
            .filter(|id| self.indices.contains_key(id));
        self.selection.anchor = self
            .selection
            .current
            .and_then(|id| self.indices.get(&id).copied());
        self.reveal = None;
        self.rows = Some(
            rows.into_iter()
                .map(|object| Row {
                    object,
                    state: RowState::Invalid,
                })
                .collect(),
        );
    }

    fn update_messages(&mut self) {
        self.messages = self
            .rows
            .iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, row)| {
                let detail = row.state.reason()?;
                let obj = &row.object;
                Some((
                    index,
                    format!("{} · {}.{} — {detail}", obj.kind, obj.owner, obj.name),
                ))
            })
            .collect();
    }

    fn poll(&mut self) {
        let Some(pending) = &self.pending else { return };
        let result = loop {
            match pending.events.try_recv() {
                Ok(WorkerEvent::Progress(id, state)) => {
                    if let Some(&index) = self.indices.get(&id)
                        && let Some(row) = self.rows.as_mut().and_then(|rows| rows.get_mut(index))
                    {
                        if state == CompileStatus::Running {
                            self.reveal = Some(index);
                        }
                        row.state = RowState::Reported(state);
                    }
                }
                Ok(WorkerEvent::Finished(result)) => break result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    break Err("A tarefa Oracle foi interrompida.".into());
                }
            }
        };
        let operation = pending.operation;
        self.pending = None;
        match result {
            Ok(Output::Listed(rows)) => self.replace_rows(rows),
            Ok(Output::Recompiled { .. }) => self.update_messages(),
            Ok(Output::Source(source)) => self.source = Some(source),
            Err(error) if operation == Operation::Recompile => {
                for row in self.rows.iter_mut().flatten() {
                    if matches!(
                        row.state,
                        RowState::Waiting | RowState::Reported(CompileStatus::Running)
                    ) {
                        row.state = RowState::Unconfirmed;
                    }
                }
                self.error = Some(format!(
                    "{error} Atualize a lista para conferir quais objetos continuam inválidos."
                ));
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        profile: &database::Profile,
        online: bool,
        connecting: bool,
        object_compiling: bool,
    ) -> Option<ViewAction> {
        let p = palette(ui);
        let busy = self.pending.as_ref().map(|job| job.operation);
        let ready = online && busy.is_none();
        let mut request = None;
        let mut compile = false;
        let rows = self.rows.as_deref().unwrap_or_default();
        let candidates = rows.iter().filter(|row| row.state.can_recompile()).count();
        bar(ui, 35., 6., p.surface, |ui| {
            let refresh_label = if !online && !connecting {
                "Conectar"
            } else {
                "Atualizar"
            };
            if ui
                .add_enabled_ui(busy.is_none() && !connecting, |ui| {
                    action(ui, Icon::RefreshCw, refresh_label, Kind::Plain)
                })
                .inner
                .on_hover_text(shortcuts::bindings(ui.ctx()).tooltip(
                    shortcuts::Action::Refresh,
                    "Consultar novamente os objetos inválidos",
                ))
                .clicked()
            {
                request = Some(Request::List);
            }
            compile = ui
                .add_enabled_ui(
                    ready && !profile.read_only && !object_compiling && candidates > 0,
                    |ui| action(ui, Icon::Play, "Recompilar todos", Kind::Plain),
                )
                .inner
                .clicked();
            if self.rows.is_some() && ui.available_width() > 100. {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let count = rows.len();
                    let label = if let Some(job) = self
                        .pending
                        .as_ref()
                        .filter(|j| j.operation == Operation::Recompile)
                    {
                        let pending = rows
                            .iter()
                            .filter(|row| {
                                matches!(
                                    row.state,
                                    RowState::Waiting | RowState::Reported(CompileStatus::Running)
                                )
                            })
                            .count();
                        format!(
                            "Concluídos {}/{}",
                            job.total.saturating_sub(pending),
                            job.total
                        )
                    } else if rows.iter().any(|r| !matches!(r.state, RowState::Invalid)) {
                        let valid = rows
                            .iter()
                            .filter(|r| matches!(r.state, RowState::Reported(CompileStatus::Valid)))
                            .count();
                        format!("Válidos {valid}/{count}")
                    } else if count == 1 {
                        "1 objeto".into()
                    } else {
                        format!("{count} objetos")
                    };
                    ui.label(RichText::new(label).color(p.muted));
                });
            }
        });
        if compile && profile.production {
            self.confirm = true;
            compile = false;
        }
        if self.confirm {
            let modal = ui::dialog(
                ui.ctx(),
                ui.scope_id().with("invalid-confirm"),
                455.,
                |ui| {
                    ui.label(
                        RichText::new("Recompilar em produção?")
                            .font(bold(19.))
                            .color(p.danger),
                    );
                    ui.label(format!(
                        "{} · {}:{} / {} {}",
                        profile.name,
                        profile.host,
                        profile.port,
                        target_kind(profile),
                        profile.database
                    ));
                    ui.label(format!("Quantidade de objetos a recompilar: {candidates}"));
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        compile = ui
                            .add_enabled_ui(ready && !object_compiling, |ui| {
                                action(ui, Icon::Play, "Recompilar todos", Kind::Danger)
                            })
                            .inner
                            .clicked();
                        if action(ui, Icon::X, "Voltar", Kind::Plain).clicked() {
                            ui.close();
                        }
                    });
                },
            );
            if compile || modal.should_close() {
                self.confirm = false;
            }
        }
        if compile {
            request = Some(Request::Recompile(
                rows.iter()
                    .filter(|row| row.state.can_recompile())
                    .map(|row| row.object.clone())
                    .collect(),
            ));
        }
        let status = match busy {
            Some(Operation::List) => Some("Consultando objetos inválidos…"),
            Some(Operation::Recompile) => Some("Recompilando objetos inválidos…"),
            Some(Operation::Source) => Some("Carregando código e erros de compilação…"),
            None if connecting => Some("Conectando ao perfil…"),
            None if !online => Some("Perfil desconectado."),
            None if matches!(&self.rows, Some(rows) if rows.is_empty()) => {
                Some("Nenhum objeto inválido visível para este usuário.")
            }
            _ => None,
        };
        if let Some(error) = &self.error {
            ui.colored_label(p.danger, error);
        }
        if let Some(status) = status {
            ui.horizontal(|ui| {
                if busy.is_some() || connecting {
                    ui::busy(ui);
                }
                ui.label(RichText::new(status).color(p.muted));
            });
        }
        if !self.messages.is_empty() {
            Panel::bottom(ui.scope_id().with("recompile-results"))
                .resizable(true)
                .default_size(112.)
                .frame(Frame::NONE.fill(p.surface))
                .show(ui, |ui| {
                    ui::section(ui, "Resultado da recompilação");
                    ScrollArea::both().auto_shrink([false; 2]).show_rows(
                        ui,
                        20.,
                        self.messages.len(),
                        |ui, range| {
                            for (index, message) in &self.messages[range] {
                                let row = &rows[*index];
                                let navigable = ready && matches!(row.state, RowState::Reported(CompileStatus::Invalid(_)));
                                let sense = if navigable { Sense::click() } else { Sense::hover() };
                                let response = ui.add_sized(
                                    [ui.available_width(), 20.],
                                    egui::Label::new(message).extend().selectable(false).sense(sense),
                                );
                                if navigable {
                                    let activated = activate_row(&response, row.object.id, &mut self.selection.current);
                                    if response.clicked() || activated {
                                        self.selection.select_only(*index, row.object.id);
                                        self.reveal = Some(*index);
                                    }
                                    if activated {
                                        request = Some(Request::Source(row.object.clone()));
                                    }
                                }
                                response.on_hover_ui(|ui| {
                                    ui.label(message);
                                    if navigable {
                                        ui.label("Clique duas vezes ou pressione Enter para abrir o erro no editor.");
                                    }
                                });
                            }
                        },
                    );
                });
        }
        if !rows.is_empty()
            && let Some(action) =
                objects_grid(ui, rows, &mut self.selection, self.reveal.take(), ready)
        {
            return Some(action);
        }
        request.map(ViewAction::Request)
    }
}

fn activate_row(response: &egui::Response, id: i64, selected: &mut Option<i64>) -> bool {
    let same_row = *selected == Some(id);
    let activate = (same_row && (response.double_clicked() || response.triple_clicked()))
        || (response.has_focus() && response.ctx.input(|i| i.key_pressed(egui::Key::Enter)));
    if response.clicked() || activate {
        *selected = Some(id);
    }
    if response.clicked() {
        response.request_focus();
    }
    activate
}

fn objects_grid(
    ui: &mut Ui,
    rows: &[Row],
    selection: &mut RowSelection,
    reveal: Option<usize>,
    ready: bool,
) -> Option<ViewAction> {
    let p = palette(ui);
    let mut open = None;
    // Reserve scrollbar space in both bands so the headers and names stay aligned.
    let width = (ui.available_width() - ui.spacing().scroll.bar_width - 8.).max(1.);
    let starts = [0., width * 0.35, width * 0.60, width * 0.77, width];
    let header_font = theme::grid_font(ui, bold(12.));
    let body_font = theme::grid_font(ui, egui::FontId::proportional(13.));
    let (header_height, row_height) = ui.fonts_mut(|fonts| {
        (
            (26. + header_font.size - 12.).max(fonts.row_height(&header_font) + 5.),
            (25. + body_font.size - 13.).max(fonts.row_height(&body_font) + 3.),
        )
    });
    let draw =
        |ui: &Ui, rect: egui::Rect, cells: [&str; 4], status_color: egui::Color32, header: bool| {
            let font = if header { &header_font } else { &body_font };
            for (i, label) in cells.into_iter().enumerate() {
                let x = rect.left() + starts[i];
                let end = rect.left() + starts[i + 1];
                let cell = egui::Rect::from_x_y_ranges(x..=end, rect.y_range());
                let color = if header {
                    p.muted
                } else if i == 3 {
                    status_color
                } else {
                    p.text
                };
                let painter = ui.painter_at(cell);
                let mut job =
                    egui::text::LayoutJob::simple_singleline(label.to_owned(), font.clone(), color);
                job.wrap =
                    egui::text::TextWrapping::truncate_at_width((cell.width() - 12.).max(1.));
                let galley = painter.layout_job(job);
                painter.galley(
                    cell.left_center() + vec2(6., -galley.size().y * 0.5),
                    galley,
                    color,
                );
            }
            ui::hline(ui, rect);
        };
    ui.spacing_mut().item_spacing.y = 0.;
    let (header, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), header_height), Sense::hover());
    ui.painter().rect_filled(header, 0, p.subtle);
    draw(
        ui,
        header,
        ["Objeto", "Proprietário", "Tipo", "Estado"],
        p.muted,
        true,
    );
    let scroll = ScrollArea::vertical()
        .auto_shrink([false; 2])
        .id_salt("objetos");
    // Only move the viewport far enough to reveal the object currently being processed.
    let scroll = if let Some(index) = reveal {
        let id = ui.make_persistent_id(egui::IdSalt::new("objetos"));
        let offset =
            egui::scroll_area::State::load(ui.ctx(), id).map_or(0., |s| s.clamped_offset().y);
        let top = index as f32 * row_height;
        let height = ui.available_height().max(row_height);
        let target = offset.clamp((top + row_height - height).max(0.), top);
        scroll.vertical_scroll_offset(target)
    } else {
        scroll
    };
    scroll.show_rows(ui, row_height, rows.len(), |ui, visible| {
        let modifiers = ui.input(|input| input.modifiers);
        for index in visible {
            let row = &rows[index];
            let obj = &row.object;
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::click());
            let activated = activate_row(&response, obj.id, &mut selection.current);
            if response.clicked() {
                selection.click(rows, index, modifiers);
            }
            if response.secondary_clicked() {
                if selection.ids.contains(&obj.id) {
                    selection.current = Some(obj.id);
                } else {
                    selection.select_only(index, obj.id);
                }
                response.request_focus();
            }
            let selected = selection.ids.contains(&obj.id);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::ListItem,
                    ready,
                    selected,
                    format!(
                        "{} · {}.{} · {}",
                        obj.kind,
                        obj.owner,
                        obj.name,
                        row.state.label()
                    ),
                )
            });
            if ready && activated && !modifiers.shift && !modifiers.command {
                open = Some(ViewAction::Request(Request::Source(obj.clone())));
            }
            if response.secondary_clicked() || egui::Popup::is_any_open(ui.ctx()) {
                response.context_menu(|ui| {
                    let selected_rows = || {
                        rows.iter()
                            .filter(|row| selection.ids.contains(&row.object.id))
                    };
                    let supported = selected_rows()
                        .all(|row| explorer::oracle_has_object_ddl(&row.object.kind));
                    let generate = ui
                        .add_enabled_ui(ready && selected && supported, |ui| {
                            action(ui, Icon::FileCode, "Gerar DDL", Kind::Plain)
                        })
                        .inner;
                    let generate = if supported {
                        generate
                    } else {
                        generate.on_disabled_hover_text(
                            "A seleção contém um objeto sem DDL disponível.",
                        )
                    };
                    if generate.clicked()
                        && let Some(query) =
                            explorer::oracle_objects_ddl(selected_rows().map(|row| {
                                let object = &row.object;
                                (
                                    object.owner.as_str(),
                                    object.name.as_str(),
                                    object.kind.as_str(),
                                    Some(object.id),
                                )
                            }))
                    {
                        open = Some(ViewAction::GenerateDdl(query));
                        ui.close();
                    }
                });
            }
            let running = matches!(row.state, RowState::Reported(CompileStatus::Running));
            if running || selected || response.hovered() {
                ui.painter().rect_filled(
                    rect,
                    0,
                    if running || selected { p.tint } else { p.hover },
                );
            }
            let color = match &row.state {
                RowState::Reported(CompileStatus::Valid) => p.accent,
                RowState::Reported(CompileStatus::Invalid(_)) => p.danger,
                RowState::Reported(CompileStatus::Running | CompileStatus::Unavailable(_))
                | RowState::Unconfirmed => p.warning,
                _ => p.muted,
            };
            draw(
                ui,
                rect,
                [&obj.name, &obj.owner, &obj.kind, row.state.label()],
                color,
                false,
            );
            response.on_hover_ui(|ui| {
                ui.label(format!("{}.{} · {}", obj.owner, obj.name, obj.kind));
                if let Some(detail) = row.state.reason() {
                    ui.label(detail);
                }
                ui.label("Clique duas vezes para abrir o código e os erros.");
            });
        }
    });
    open
}

impl Tab {
    pub(crate) fn recompiling_invalid_objects(&self) -> bool {
        self.invalid_objects
            .as_deref()
            .is_some_and(InvalidObjects::recompiling)
    }
}

impl App {
    pub(crate) fn mark_oracle_object_compiled(
        &mut self,
        connection: Id,
        context: Option<&database::OracleContext>,
        object: &Object,
        status: CompileStatus,
    ) {
        if let Some(view) = self
            .tabs
            .iter_mut()
            .filter(|tab| tab.connection == Some(connection))
            .find_map(|tab| tab.invalid_objects.as_deref_mut())
            && view.context.as_ref().map(Result::as_ref).transpose() == Ok(context)
            && let Some(&index) = view.indices.get(&object.id)
            && let Some(row) = view.rows.as_mut().and_then(|rows| rows.get_mut(index))
            && row.object == *object
        {
            row.state = RowState::Reported(status);
            view.update_messages();
        }
    }

    pub(crate) fn open_invalid_objects(&mut self, profile: Id) {
        let Some(conn) = self
            .connection(Some(profile))
            .filter(|c| c.profile.engine == database::Engine::Oracle)
        else {
            return;
        };
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|tab| tab.connection == Some(profile) && tab.invalid_objects.is_some())
        {
            self.activate(Some(tab.id));
            if self
                .connection(Some(profile))
                .is_some_and(|c| c.live.is_none())
            {
                self.connect(profile);
            }
            return;
        }
        let name = format!("Objetos inválidos · {}", conn.profile.name);
        self.add_tab(name, String::new(), Some(profile), None);
        self.tab_mut().unwrap().invalid_objects = Some(Box::default());
        self.refresh_invalid_objects();
    }

    pub(crate) fn refresh_invalid_objects(&mut self) {
        let Some(tab) = self.tab().filter(|tab| tab.invalid_objects.is_some()) else {
            return;
        };
        let Some(id) = tab.connection else { return };
        if self
            .connection(Some(id))
            .is_some_and(|conn| conn.live.is_none())
        {
            if let Some(view) = self.tab_mut().and_then(|tab| tab.invalid_objects.as_mut()) {
                view.error = None;
                view.refresh_after_connect = true;
            }
            self.connect(id);
        } else {
            self.request_invalid_objects(Request::List);
        }
    }

    fn request_invalid_objects(&mut self, request: Request) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| Some(tab.id) == self.active) else {
            return;
        };
        if let Some(view) = &mut tab.invalid_objects
            && let Some(conn) = self.connections.iter().find(|conn| {
                Some(conn.id) == tab.connection
                    && conn.profile.engine == database::Engine::Oracle
                    && conn.live.is_some()
            })
        {
            view.start(conn, request, &self.ctx);
        }
    }

    pub(crate) fn poll_invalid_objects(&mut self) {
        let mut open = None;
        for tab in &mut self.tabs {
            let Some(view) = &mut tab.invalid_objects else {
                continue;
            };
            let conn = self.connections.iter().find(|conn| {
                Some(conn.id) == tab.connection && conn.profile.engine == database::Engine::Oracle
            });
            view.poll();
            let Some((conn, live)) = conn.and_then(|conn| Some((conn, conn.live.as_ref()?))) else {
                if !view.recompiling() {
                    view.pending = None;
                }
                view.source = None;
                view.confirm = false;
                continue;
            };
            if view.context != live.oracle_context {
                // Let a submitted batch finish on its original connection. Discard that
                // snapshot before showing rows or opening source in the new container.
                if view.recompiling() {
                    continue;
                }
                **view = InvalidObjects {
                    context: live.oracle_context.clone(),
                    ..Default::default()
                };
            }
            if Some(tab.id) != self.active {
                continue;
            }
            if let Some(source) = view.source.take() {
                open = Some((conn.id, source));
            } else if view.pending.is_none()
                && (std::mem::take(&mut view.refresh_after_connect)
                    || view.rows.is_none() && view.error.is_none())
            {
                view.start(conn, Request::List, &self.ctx);
            }
        }
        if let Some((id, source)) = open {
            self.open_invalid_source(id, source);
        }
    }

    pub(crate) fn invalid_objects_workspace(&mut self, ui: &mut Ui) {
        let connection = self.tab().and_then(|tab| tab.connection);
        let object_compiling = self
            .tabs
            .iter()
            .any(|tab| tab.connection == connection && tab.recompiling_oracle_object());
        let Some(tab) = self.tabs.iter_mut().find(|tab| Some(tab.id) == self.active) else {
            return;
        };
        let Some(conn) = self
            .connections
            .iter()
            .find(|conn| Some(conn.id) == tab.connection)
        else {
            ui.label("Perfil indisponível.");
            return;
        };
        let Some(view) = &mut tab.invalid_objects else {
            return;
        };
        let request = ui
            .push_id(("invalid-objects", tab.id), |ui| {
                view.show(
                    ui,
                    &conn.profile,
                    conn.live.is_some(),
                    conn.connecting.is_some(),
                    object_compiling,
                )
            })
            .inner;
        match request {
            Some(ViewAction::Request(Request::List)) => self.refresh_invalid_objects(),
            Some(ViewAction::Request(request)) => self.request_invalid_objects(request),
            Some(ViewAction::GenerateDdl(query)) => {
                self.open_grid_ddl(conn.id, "DDL · Objetos inválidos".into(), query);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Shape};

    fn click(pos: Pos2) -> Vec<Event> {
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        vec![Event::PointerMoved(pos), button(true), button(false)]
    }

    fn position(frame: &FullOutput, label: &str) -> Pos2 {
        frame
            .shapes
            .iter()
            .rev()
            .find_map(|shape| {
                let Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let center = text.galley.rect.translate(text.pos.to_vec2()).center();
                (text.galley.text() == label && shape.clip_rect.contains(center)).then_some(center)
            })
            .unwrap_or_else(|| panic!("Elemento ausente: {label}"))
    }

    fn fixture_objects(count: i64) -> Vec<Object> {
        (0..count)
            .map(|id| Object {
                owner: "TESTE".into(),
                name: format!("PROC_{id}"),
                kind: "PROCEDURE".into(),
                id,
            })
            .collect()
    }

    fn pending(view: &mut InvalidObjects, op: Operation) -> mpsc::Sender<WorkerEvent> {
        let (send, events) = mpsc::channel();
        let total = view.rows.as_ref().unwrap().len();
        view.pending = Some(Pending {
            operation: op,
            total,
            events,
        });
        send
    }

    #[test]
    fn follows_current_row_and_keeps_outcomes_until_a_successful_refresh() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let profile = database::Profile {
            engine: database::Engine::Oracle,
            ..Default::default()
        };
        let objects = fixture_objects(40);
        let mut view = InvalidObjects::default();
        view.replace_rows(objects.clone());
        for row in view.rows.as_mut().unwrap() {
            row.state = RowState::Waiting;
        }
        let send = pending(&mut view, Operation::Recompile);
        let frame = |view: &mut InvalidObjects, events| {
            let mut req = None;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780., 320.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(request) = view.show(ui, &profile, true, false, false) {
                        req = Some(request);
                    }
                },
            );
            out.textures_delta.clear();
            (out, req)
        };
        frame(&mut view, vec![]);
        let last = 39;
        for i in 0..last {
            send.send(WorkerEvent::Progress(i, CompileStatus::Valid))
                .unwrap();
        }
        send.send(WorkerEvent::Progress(last, CompileStatus::Running))
            .unwrap();
        view.poll();
        let (out, _) = frame(&mut view, vec![]);
        assert_eq!(
            position(&out, "Recompilando…").y,
            position(&out, "PROC_39").y
        );
        position(&out, "Concluídos 39/40");
        send.send(WorkerEvent::Progress(
            last,
            CompileStatus::Invalid("PLS-00201".into()),
        ))
        .unwrap();
        let remaining = vec![objects[39].clone()];
        send.send(WorkerEvent::Finished(Ok(Output::Recompiled {
            remaining: remaining.clone(),
            messages: vec![],
        })))
        .unwrap();
        view.poll();
        let (out, _) = frame(&mut view, vec![]);
        position(&out, "Válido");
        position(&out, "PROCEDURE · TESTE.PROC_39 — PLS-00201");
        position(&out, "Válidos 39/40");
        let (_, rerun) = frame(&mut view, click(position(&out, "Recompilar todos")));
        assert!(
            matches!(rerun, Some(ViewAction::Request(Request::Recompile(rows))) if rows == remaining)
        );
        assert!(matches!(
            frame(&mut view, click(position(&out, "Atualizar"))).1,
            Some(ViewAction::Request(Request::List))
        ));
        let send = pending(&mut view, Operation::List);
        send.send(WorkerEvent::Finished(Err("Falha de leitura".into())))
            .unwrap();
        view.poll();
        assert_eq!(view.rows.as_ref().unwrap().len(), 40);
        let send = pending(&mut view, Operation::List);
        send.send(WorkerEvent::Finished(Ok(Output::Listed(remaining))))
            .unwrap();
        view.poll();
        let rows = view.rows.as_ref().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].object.id, last);
        assert!(matches!(rows[0].state, RowState::Invalid));
    }

    #[test]
    fn results_open_the_object_for_the_clicked_message_with_double_click_or_enter() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut view = InvalidObjects::default();
        let mut rows = fixture_objects(2);
        rows[0].name = "CALCULAR".into();
        rows[1].name = "CALCULAR".into();
        rows[1].owner = "AUDITORIA".into();
        view.replace_rows(rows.clone());
        let worker = pending(&mut view, Operation::Recompile);
        for obj in &rows {
            worker
                .send(WorkerEvent::Progress(
                    obj.id,
                    CompileStatus::Invalid("PLS-00201".into()),
                ))
                .unwrap();
        }
        worker
            .send(WorkerEvent::Finished(Ok(Output::Recompiled {
                remaining: rows.clone(),
                messages: Vec::new(),
            })))
            .unwrap();
        view.poll();
        let mut frame = |events| {
            let mut request = None;
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(680., 420.))),
                    ..Default::default()
                },
                |ui| {
                    if let Some(action) =
                        view.show(ui, &database::Profile::default(), true, false, false)
                    {
                        request = Some(action);
                    }
                },
            );
            output.textures_delta.clear();
            (output, request)
        };
        frame(vec![]);
        let (out, _) = frame(vec![]);
        let first = position(&out, "PROCEDURE · TESTE.CALCULAR — PLS-00201");
        let second = position(&out, "PROCEDURE · AUDITORIA.CALCULAR — PLS-00201");
        assert!(frame(click(first)).1.is_none());
        assert!(frame(click(second)).1.is_none());
        assert!(matches!(
            frame(click(second)).1,
            Some(ViewAction::Request(Request::Source(obj))) if obj == rows[1]
        ));
        assert!(frame(click(first)).1.is_none());
        let enter = Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        assert!(matches!(
            frame(vec![enter]).1,
            Some(ViewAction::Request(Request::Source(obj))) if obj == rows[0]
        ));
    }

    #[test]
    fn interrupted_batch_preserves_confirmed_results_and_identifies_unconfirmed_rows() {
        let mut view = InvalidObjects::default();
        view.replace_rows(fixture_objects(3));
        for row in view.rows.as_mut().unwrap() {
            row.state = RowState::Waiting;
        }
        let send = pending(&mut view, Operation::Recompile);
        send.send(WorkerEvent::Progress(0, CompileStatus::Valid))
            .unwrap();
        send.send(WorkerEvent::Progress(1, CompileStatus::Running))
            .unwrap();
        drop(send);
        view.poll();
        let rows = view.rows.as_ref().unwrap();
        assert_eq!(rows[0].state.label(), "Válido");
        assert!(matches!(rows[1].state, RowState::Unconfirmed));
        assert!(matches!(rows[2].state, RowState::Unconfirmed));
        assert!(view.error.is_some());
    }

    #[test]
    fn double_click_opens_clicked_object_and_production_batch_requires_confirmation() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let profile = database::Profile {
            engine: database::Engine::Oracle,
            production: true,
            ..Default::default()
        };
        let rows: Vec<_> = ["AUDITORIA", "FINANCEIRO"]
            .iter()
            .enumerate()
            .map(|(index, owner)| Object {
                owner: owner.to_string(),
                name: "CALCULAR".into(),
                kind: "FUNCTION".into(),
                id: index as i64 + 10,
            })
            .collect();
        let mut view = InvalidObjects::default();
        view.replace_rows(rows);
        let mut frame = |events| {
            let mut request = None;
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 512.))),
                    ..Default::default()
                },
                |ui| {
                    if let Some(command) = view.show(ui, &profile, true, false, false) {
                        request = Some(command);
                    }
                },
            );
            output.textures_delta.clear();
            (output, request)
        };
        frame(vec![]);
        let (out, _) = frame(vec![]);
        let second = position(&out, "FINANCEIRO");
        assert!(frame(click(position(&out, "AUDITORIA"))).1.is_none());
        assert!(frame(click(second)).1.is_none());
        assert!(matches!(
            frame(click(second)).1,
            Some(ViewAction::Request(Request::Source(obj))) if obj.owner == "FINANCEIRO" && obj.id == 11
        ));
        assert!(frame(click(position(&out, "Recompilar todos"))).1.is_none());
        let (modal, _) = frame(vec![]);
        position(&modal, "Recompilar em produção?");
        let confirm = position(&modal, "Recompilar todos");
        assert!(matches!(
            frame(click(confirm)).1,
            Some(ViewAction::Request(Request::Recompile(rows))) if rows.len() == 2
        ));
    }

    #[test]
    fn ddl_context_menu_keeps_multiple_rows_in_grid_order() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let profile = database::Profile {
            engine: database::Engine::Oracle,
            ..Default::default()
        };
        let mut view = InvalidObjects::default();
        view.replace_rows(fixture_objects(4));
        let frame = |view: &mut InvalidObjects, mut events: Vec<Event>, modifiers| {
            events.insert(0, Event::ModifiersChanged(modifiers));
            let mut action = None;
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 512.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(result) = view.show(ui, &profile, true, false, false) {
                        action = Some(result);
                    }
                },
            );
            output.textures_delta.clear();
            (output, action)
        };
        frame(&mut view, vec![], egui::Modifiers::NONE);
        let (out, _) = frame(&mut view, vec![], egui::Modifiers::NONE);
        let first = position(&out, "PROC_0");
        let second = position(&out, "PROC_1");
        let third = position(&out, "PROC_2");
        frame(&mut view, click(third), egui::Modifiers::NONE);
        frame(&mut view, click(first), egui::Modifiers::SHIFT);
        frame(&mut view, click(second), egui::Modifiers::COMMAND);
        assert_eq!(view.selection.ids, HashSet::from([0, 2]));

        let secondary = |pressed| Event::PointerButton {
            pos: third,
            pressed,
            button: PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut view,
            vec![
                Event::PointerMoved(third),
                secondary(true),
                secondary(false),
            ],
            egui::Modifiers::NONE,
        );
        let (out, _) = frame(&mut view, vec![], egui::Modifiers::NONE);
        let menu = position(&out, "Gerar DDL");
        let (_, result) = frame(&mut view, click(menu), egui::Modifiers::NONE);
        let Some(ViewAction::GenerateDdl(query)) = result else {
            panic!("A seleção não gerou DDL.");
        };
        assert!(query.find("PROC_0").unwrap() < query.find("PROC_2").unwrap());
        assert!(!query.contains("PROC_1"));
        assert!(!query.contains("PROC_3"));
        assert!(query.to_ascii_lowercase().contains("object_id"));
    }
}
