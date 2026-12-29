use super::ide_command::{Command, CommandKind, parse_command};
use super::{App, Connection, Dialog, Id, profile_driver};
use database::{Catalog, CatalogScope, ObjectKind};
use egui::{Align, ComboBox, Context, Key, Layout, RichText, ScrollArea, TextEdit};
use explorer::{Action, ObjectSpec};
use theme::bold;

pub(crate) struct CommandDialog {
    connection: Option<Id>,
    input: String,
    test: bool,
    focus: bool,
    error: Option<String>,
    pending: Option<Request>,
    choices: Vec<Candidate>,
}

enum Request {
    Lookup(Command),
    Open(Candidate),
}

struct Candidate {
    oid: u32,
    schema: String,
    name: String,
    kind: ObjectKind,
    label: String,
}

impl App {
    pub(crate) fn open_ide_command(&mut self, test: bool) {
        let connection = self.tab().and_then(|tab| tab.connection).or(self.selected);
        let mut connected = self.connections.iter().filter(|conn| conn.live.is_some());
        let connection = connection.or_else(|| {
            let id = connected.next()?.id;
            connected.next().is_none().then_some(id)
        });
        self.dialog = Some(Dialog::IdeCommand(Box::new(CommandDialog {
            connection,
            input: if test { "test ".into() } else { String::new() },
            test,
            focus: true,
            error: None,
            pending: None,
            choices: Vec::new(),
        })));
    }

    pub(crate) fn show_ide_command(&mut self, ctx: &Context) {
        let Some(Dialog::IdeCommand(form)) = &mut self.dialog else {
            return;
        };
        let mut close = false;
        let modal = ui::dialog(ctx, egui::Id::unique("ide-command"), 520., |ui| {
            let title = if form.test {
                "Testar com depuração"
            } else {
                "Comando da IDE"
            };
            ui.label(RichText::new(title).font(bold(20.)));
            let pending = form.pending.is_some();
            let active = find_connection(&self.connections, form.connection);
            let response = ui
                .add_enabled_ui(!pending, |ui| {
                    ComboBox::from_id_salt("ide-command-profile")
                        .width(ui.available_width())
                        .selected_text(
                            active.map_or_else(
                                || "Selecione uma conexão ativa".into(),
                                connection_label,
                            ),
                        )
                        .show_ui(ui, |ui| {
                            for conn in self.connections.iter().filter(|c| c.live.is_some()) {
                                if ui
                                    .selectable_value(
                                        &mut form.connection,
                                        Some(conn.id),
                                        connection_label(conn),
                                    )
                                    .clicked()
                                {
                                    form.error = None;
                                    form.choices.clear();
                                }
                            }
                        });
                    ui.add(
                        TextEdit::singleline(&mut form.input)
                            .desired_width(ui.available_width())
                            .hint_text("edit tbvideos")
                            .font(egui::TextStyle::Monospace),
                    )
                })
                .inner;
            if std::mem::take(&mut form.focus) {
                response.request_focus();
            }
            if response.changed() {
                form.error = None;
                form.choices.clear();
            }
            ui.label(if form.test {
                "Use TEST esquema.rotina para preparar uma chamada no depurador."
            } else {
                "Use EDIT esquema.tabela para abrir os dados ou TEST esquema.rotina para preparar um teste."
            });
            if let Some(error) = &form.error {
                ui.colored_label(ui::palette(ui).danger, error);
            } else if pending {
                ui.label("Localizando objeto no catálogo…");
            } else if !form.choices.is_empty() {
                ui.label("Escolha o objeto");
                let mut chosen = None;
                ScrollArea::vertical()
                    .max_height(ui::dialog_body_height(ctx).min(180.))
                    .show(ui, |ui| {
                        for (index, candidate) in form.choices.iter().enumerate() {
                            if ui.button(&candidate.label).clicked() {
                                chosen = Some(index);
                            }
                        }
                    });
                if let Some(index) = chosen {
                    form.pending = Some(Request::Open(form.choices.swap_remove(index)));
                    form.choices.clear();
                    ctx.request_repaint();
                }
            } else if self.connections.iter().all(|conn| conn.live.is_none()) {
                ui.label("Conecte um perfil pelo Explorador para executar um comando.");
            }
            let enabled = !pending && form.pending.is_none() && !form.input.trim().is_empty();
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.separator();
            let submit = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.button("Fechar").clicked();
                    ui.add_enabled(enabled, egui::Button::new("Executar comando"))
                        .clicked()
                })
                .inner;
            if !close && enabled && (submit || enter) {
                let result = find_connection(&self.connections, form.connection)
                    .and_then(|conn| conn.live.as_ref())
                    .ok_or_else(|| "Selecione uma conexão ativa.".to_owned())
                    .and_then(|live| parse_command(&form.input, live.session.engine));
                form.choices.clear();
                match result {
                    Ok(command) => {
                        form.error = None;
                        form.pending = Some(Request::Lookup(command));
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        form.error = Some(error);
                        response.request_focus();
                    }
                }
            }
        });
        if close || modal.should_close() {
            self.dialog = None;
        }
    }

    pub(crate) fn poll_ide_command(&mut self) {
        if !matches!(&self.dialog, Some(Dialog::IdeCommand(form)) if form.pending.is_some()) {
            return;
        }
        let Some(Dialog::IdeCommand(mut form)) = self.dialog.take() else {
            unreachable!();
        };
        match self.advance_ide_command(&mut form) {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => form.error = Some(error),
        }
        self.dialog = Some(Dialog::IdeCommand(form));
    }

    fn advance_ide_command(&mut self, form: &mut CommandDialog) -> Result<bool, String> {
        let request = form.pending.take().unwrap();
        let conn = find_connection(&self.connections, form.connection)
            .ok_or("Selecione uma conexão ativa.")?;
        let live = conn.live.as_ref().ok_or("A conexão foi encerrada.")?;
        let id = conn.id;
        let catalog = &live.catalog;
        let candidate = match request {
            Request::Lookup(command) => {
                if !catalog.loaded(&CatalogScope::Names) {
                    self.wait_for_command_catalog(
                        form,
                        id,
                        CatalogScope::Names,
                        Request::Lookup(command),
                    )?;
                    return Ok(false);
                }
                let mut matches = candidates(catalog, &command);
                match matches.len() {
                    0 => {
                        return Err(format!(
                            "Objeto não encontrado no catálogo de {}.",
                            conn.profile.name
                        ));
                    }
                    1 => matches.pop().unwrap(),
                    _ => {
                        form.choices = matches;
                        return Ok(false);
                    }
                }
            }
            Request::Open(candidate) => candidate,
        };
        if matches!(candidate.kind, ObjectKind::Function | ObjectKind::Procedure) {
            self.selected = Some(id);
            self.open_debug_test(
                id,
                database::debug::Target {
                    oid: candidate.oid,
                    schema: candidate.schema,
                    name: candidate.name,
                    kind: candidate.kind,
                },
            );
        } else {
            let spec = ObjectSpec::relation(catalog, candidate.oid)
                .filter(|spec| matches!(spec.target(catalog), Some(explorer::Target::Object(schema, object)) if schema == candidate.schema && object.name == candidate.name && object.kind == candidate.kind))
                .ok_or("Tabela indisponível no catálogo. Atualize o Explorador e tente novamente.")?;
            let scope = spec.scope(catalog);
            if !catalog.loaded(&scope) {
                self.wait_for_command_catalog(form, id, scope, Request::Open(candidate))?;
                return Ok(false);
            }
            self.object_action(
                &self.ctx.clone(),
                id,
                Action::Inspect {
                    spec,
                    page: Some("Dados"),
                },
            );
        }
        Ok(true)
    }

    fn wait_for_command_catalog(
        &mut self,
        form: &mut CommandDialog,
        id: Id,
        scope: CatalogScope,
        request: Request,
    ) -> Result<(), String> {
        if self
            .connection(Some(id))
            .and_then(|conn| conn.live.as_ref())
            .is_some_and(|live| live.catalog_failed())
        {
            return Err(
                "Não foi possível carregar o catálogo. Atualize o Explorador e tente novamente."
                    .into(),
            );
        }
        self.request_scope(id, scope);
        form.pending = Some(request);
        Ok(())
    }
}

fn find_connection(connections: &[Connection], id: Option<Id>) -> Option<&Connection> {
    let id = id?;
    connections.iter().find(|conn| conn.id == id)
}

fn connection_label(conn: &Connection) -> String {
    let state = if conn.live.is_some() {
        ""
    } else {
        " · desconectada"
    };
    format!(
        "{} · {}{state}",
        conn.profile.name,
        profile_driver(&conn.profile)
    )
}

fn candidates(catalog: &Catalog, command: &Command) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for schema in catalog.schemas.iter().filter(|schema| {
        command
            .schema
            .as_ref()
            .is_none_or(|name| name == &schema.name)
    }) {
        for object in &schema.objects {
            let name = match (command.kind, object.kind) {
                (CommandKind::Edit, ObjectKind::Table | ObjectKind::ForeignTable) => &object.name,
                (CommandKind::Test, ObjectKind::Function | ObjectKind::Procedure) => {
                    object.routine_name.as_ref().unwrap_or(&object.name)
                }
                _ => continue,
            };
            if *name == command.name {
                let mut label = format!("{}.{name}", schema.name);
                if let Some(args) = &object.routine_args {
                    label.push_str(&format!("({args})"));
                }
                candidates.push(Candidate {
                    oid: object.oid,
                    schema: schema.name.clone(),
                    name: name.clone(),
                    kind: object.kind,
                    label,
                });
            }
        }
    }
    if command.schema.is_none()
        && candidates
            .iter()
            .any(|c| c.schema == catalog.default_schema)
    {
        candidates.retain(|c| c.schema == catalog.default_schema);
    }
    candidates.sort_by(|a, b| a.label.cmp(&b.label));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Output, provider::Session};
    use database::{DbObject, Engine, Profile, Schema};

    fn object(oid: u32, name: &str, kind: ObjectKind, args: Option<&str>) -> DbObject {
        DbObject {
            oid,
            name: name.into(),
            kind,
            routine_name: args.map(|_| "calcular".into()),
            routine_args: args.map(str::to_owned),
            return_type: None,
            is_domain: false,
            ordered_set: false,
            columns: Vec::new(),
            table_options: None,
            size: None,
            sections: Default::default(),
        }
    }

    #[test]
    fn edit_uses_the_active_tab_connection_and_reopens_the_same_data_tab() {
        for (engine, schema, table) in [
            (Engine::PostgreSql, "public", "tbvideos"),
            (Engine::Oracle, "APP", "TBVIDEOS"),
        ] {
            let mut app = App::new(
                &Context::default(),
                Ok(settings::Settings {
                    profiles: ["Explorador", "Consulta"]
                        .map(|name| Profile {
                            name: name.into(),
                            engine,
                            ..Default::default()
                        })
                        .into(),
                    ..Default::default()
                }),
            );
            for conn in &mut app.connections {
                conn.connecting = Some(Session::with_catalog(Catalog {
                    engine,
                    default_schema: schema.into(),
                    schemas: vec![Schema {
                        name: schema.into(),
                        objects: vec![object(10, table, ObjectKind::Table, None)],
                    }],
                    ..Default::default()
                }));
            }
            app.poll();
            let id = app.connections[1].id;
            app.new_tab(None, "select 1".into(), Some(id));
            let draft = app.active;
            let mut opened = None;
            let ctx = app.ctx.clone();
            let frame = |app: &mut App, events| {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800., 550.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |_| app.show_ide_command(&ctx),
                )
                .drop_without_applying_deltas();
            };
            for _ in 0..2 {
                app.activate(draft);
                app.selected = Some(app.connections[0].id);
                app.open_ide_command(false);
                let Some(Dialog::IdeCommand(form)) = &mut app.dialog else {
                    panic!()
                };
                assert_eq!(form.connection, Some(id));
                frame(&mut app, vec![]);
                frame(&mut app, vec![egui::Event::Text("edit tbvideos ".into())]);
                frame(
                    &mut app,
                    vec![egui::Event::Key {
                        key: Key::Enter,
                        physical_key: Some(Key::Enter),
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
                app.poll_ide_command();
                let tab = app.tab().unwrap();
                assert_eq!(tab.connection, Some(id));
                assert_eq!(tab.object.as_ref().unwrap().page_label(), "Dados");
                assert!(matches!(&tab.output, Output::Waiting { sql, .. } if sql.contains(table)));
                assert_eq!(*opened.get_or_insert(tab.id), tab.id);
                assert!(app.dialog.is_none() && app.history.is_empty());
                assert_eq!(app.tabs[0].editor.text, "select 1");
                // After the initial load, the next command can reuse the tab.
                app.tab_mut().unwrap().output = Output::Finished(Default::default());
            }
            assert_eq!(app.tabs.len(), 2);
        }
    }

    #[test]
    fn resolves_default_schema_and_disambiguates_same_name_routine_signatures() {
        let catalog = Catalog {
            default_schema: "public".into(),
            schemas: vec![
                Schema {
                    name: "public".into(),
                    objects: vec![
                        object(1, "calcular(int)", ObjectKind::Function, Some("int")),
                        object(2, "calcular(text)", ObjectKind::Function, Some("text")),
                    ],
                },
                Schema {
                    name: "app".into(),
                    objects: vec![
                        object(3, "calcular", ObjectKind::Table, None),
                        object(4, "calcular()", ObjectKind::Procedure, Some("")),
                    ],
                },
            ],
            ..Default::default()
        };
        let find = |input| candidates(&catalog, &parse_command(input, Engine::PostgreSql).unwrap());
        let matches = find("test calcular");
        assert_eq!(matches.iter().map(|c| c.oid).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(matches[0].label, "public.calcular(int)");
        assert_eq!(find("test app.calcular")[0].oid, 4);
        assert_eq!(find("edit calcular")[0].oid, 3);
        assert!(find("edit public.calcular").is_empty());
    }
}
