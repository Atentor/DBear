use super::{App, Dialog, Id};
use database::{Engine, Profile, oracle_sql::Kind};
use std::{collections::HashMap, ops::Range};

pub struct Parameters {
    tab: Id,
    connection: Id,
    script: bool,
    sql: String,
    scope: String,
    fields: Vec<(String, String)>,
    occurrences: Vec<(Range<usize>, usize)>,
    focus_first: bool,
}

fn scope(profile: &Profile) -> String {
    serde_json::to_string(&(
        profile.engine,
        &profile.name,
        &profile.host,
        profile.port,
        &profile.database,
        &profile.user,
        &profile.schema,
        profile.oracle_sid,
    ))
    .expect("serializable profile identity")
}

fn key(name: &str) -> String {
    if name.starts_with(":\"") {
        name.to_owned()
    } else {
        name.to_uppercase()
    }
}

impl Parameters {
    pub(super) fn new(
        profile: &Profile,
        tab: Id,
        connection: Id,
        script: bool,
        sql: &str,
        saved: &settings::ParameterValues,
    ) -> Option<Self> {
        if !sql.contains([':', '$']) {
            return None;
        }
        let engine = profile.engine;
        let scope = scope(profile);
        let mut tokens = sql_editor::tokens(engine, sql).peekable();
        let mut offset = 0;
        let mut indices = HashMap::new();
        let mut fields = Vec::new();
        let mut occurrences = Vec::new();
        while let Some((kind, token)) = tokens.next() {
            let start = offset;
            offset += token.len();
            if engine == Engine::PostgreSql
                && token == ":"
                && tokens.peek().is_some_and(|(k, _)| *k == Kind::Word)
            {
                offset += tokens.next().unwrap().1.len();
            } else if kind == Kind::Parameter {
                // Oracle trigger correlation fields such as :NEW.salary are SQL source.
                if engine == Engine::Oracle && sql[offset..].trim_start().starts_with('.') {
                    continue;
                }
            } else if !(engine == Engine::Oracle
                && kind == Kind::Word
                && token.strip_prefix('$').is_some_and(|digits| {
                    !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())
                }))
            {
                continue;
            }
            let name = &sql[start..offset];
            let key = key(name);
            let index = *indices.entry(key.clone()).or_insert_with(|| {
                let value = saved
                    .get(&scope)
                    .and_then(|s| s.get(&key))
                    .cloned()
                    .unwrap_or_default();
                fields.push((name.to_owned(), value));
                fields.len() - 1
            });
            occurrences.push((start..offset, index));
        }
        if fields.is_empty() {
            return None;
        }
        Some(Self {
            tab,
            connection,
            script,
            sql: sql.to_owned(),
            scope,
            fields,
            occurrences,
            focus_first: true,
        })
    }

    pub(super) fn matches(&self, profile: &Profile) -> bool {
        self.scope == scope(profile)
    }

    pub(super) fn remember(&self, saved: &mut settings::ParameterValues) {
        let values = saved.entry(self.scope.clone()).or_default();
        for (name, value) in &self.fields {
            values.insert(key(name), value.clone());
        }
    }

    pub(super) fn render(&self, engine: Engine) -> String {
        let literals: Vec<_> = self
            .fields
            .iter()
            .map(|(_, value)| literal(engine, value))
            .collect();
        let mut result = String::new();
        let mut previous = 0;
        for (range, index) in &self.occurrences {
            result.push_str(&self.sql[previous..range.start]);
            // A negative value after a minus operator must not start a line comment.
            result.push(' ');
            result.push_str(&literals[*index]);
            result.push(' ');
            previous = range.end;
        }
        result.push_str(&self.sql[previous..]);
        result
    }
}

fn literal(engine: Engine, value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("NULL") {
        return "NULL".into();
    }
    if trimmed.bytes().any(|c| c.is_ascii_digit()) && trimmed.parse::<f64>().is_ok() {
        return trimmed.into();
    }
    let text = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .map(|s| s.replace("''", "'"));
    let escaped = text.as_deref().unwrap_or(value).replace('\'', "''");
    if engine == Engine::PostgreSql && escaped.contains('\\') {
        format!("E'{}'", escaped.replace('\\', "\\\\"))
    } else {
        format!("'{escaped}'")
    }
}

impl App {
    pub(crate) fn parameter_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Parameters(params)) = self.dialog.as_mut() else {
            return;
        };
        let accent = self
            .connections
            .iter()
            .find(|c| c.id == params.connection)
            .and_then(|c| c.profile.accent);
        let mut run = false;
        let modal = ui::dialog(ctx, egui::Id::unique("sql-parameters"), 480., |ui| {
            theme::color_profile(ui, accent);
            ui.label(egui::RichText::new("Parâmetros da consulta").font(theme::bold(20.)));
            ui.weak("Informe um número, texto ou NULL. Use aspas simples para manter um número como texto.");
            egui::ScrollArea::vertical()
                .max_height((ui::dialog_body_height(ctx) - 90.).clamp(72., 400.))
                .show(ui, |ui| {
                    let longest = params
                        .fields
                        .iter()
                        .map(|(name, _)| name.chars().count())
                        .max()
                        .unwrap_or_default() as f32;
                    let label_width = (longest * 8. + 8.)
                        .max(64.)
                        .min(ui.available_width() * 0.38);
                    ui.spacing_mut().item_spacing.y = 8.;
                    for (name, value) in &mut params.fields {
                        ui.horizontal(|ui| {
                            let (_, label) = ui.allocate_space(egui::vec2(label_width, 0.));
                            let focus = std::mem::take(&mut params.focus_first);
                            let id = ui.make_persistent_id(("parameter", name.as_str()));
                            let response =
                                ui::dialog_text_field(ui, id, value, "Valor", focus).response;
                            let label = egui::Rect::from_x_y_ranges(
                                label.x_range(),
                                response.rect.y_range(),
                            );
                            ui.put(
                                label,
                                egui::Label::new(egui::RichText::new(name.as_str()).monospace())
                                    .truncate()
                                    .halign(egui::Align::Min),
                            )
                            .on_hover_text(name.as_str());
                            if focus {
                                response.request_focus();
                            }
                            run |= response.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        });
                    }
                });
            ui.separator();
            let ready = params.fields.iter().all(|(_, v)| !v.trim().is_empty());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                run |= ui
                    .add_enabled_ui(ready, |ui| {
                        ui::action(ui, theme::Icon::Play, "Executar", ui::Kind::Primary).clicked()
                    })
                    .inner;
                if ui::action(ui, theme::Icon::X, "Cancelar", ui::Kind::Plain).clicked() {
                    ui.close();
                }
            });
            run &= ready;
        });
        if run {
            if let Some(Dialog::Parameters(params)) = self.dialog.take() {
                self.execute_with_parameters(
                    params.script,
                    Some((params.tab, params.connection, &params.sql)),
                    Some(&params),
                );
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::Settings;

    #[test]
    fn parameter_names_are_centered_on_the_matching_inputs() {
        let ctx = egui::Context::default();
        let profile = Profile::default();
        let mut app = App::new(&ctx, Ok(Settings::default()));
        let mut params = Parameters::new(
            &profile,
            0,
            0,
            false,
            "SELECT :filter, :owner",
            &Default::default(),
        )
        .unwrap();
        params.fields[1].1 = "demo".into();
        app.dialog = Some(Dialog::Parameters(Box::new(params)));
        let mut render = || {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 420.),
                    )),
                    ..Default::default()
                },
                |_| app.parameter_dialog(&ctx),
            )
        };
        render().drop_without_applying_deltas();
        let frame = render();
        let center_y = |label| {
            frame
                .shapes
                .iter()
                .find_map(|painted| match &painted.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos.y + text.galley.size().y / 2.)
                    }
                    _ => None,
                })
                .unwrap()
        };
        for (name, input) in [(":filter", "Valor"), (":owner", "demo")] {
            assert!((center_y(name) - center_y(input)).abs() <= 1.);
        }
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn oracle_cost_filters_ignore_literals_and_share_repeated_parameters() {
        let sql = "SELECT q'[:ignored]' FROM TBESTENTRADA_ITENS A WHERE A.COD_EMPRESA = :PEMPRESA
            AND A.COD_FILIAL = :PFILIAL AND A.NUM_LANCAMENTO = :PLANCAMENTO
            AND A.COD_PRODUTO = :PPRODUTO /* :ignored */ UNION ALL
            SELECT '24/06/2025' FROM TBESTHISTORICOCUSTOS WHERE COD_EMPRESA = :pempresa";
        let profile = Profile {
            engine: Engine::Oracle,
            ..Default::default()
        };
        let mut form = Parameters::new(&profile, 1, 0, false, sql, &Default::default()).unwrap();
        let names: Vec<_> = form.fields.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [":PEMPRESA", ":PFILIAL", ":PLANCAMENTO", ":PPRODUTO"]
        );
        for ((_, field), value) in form.fields.iter_mut().zip(["1", "0", "77", "232"]) {
            *field = value.into();
        }
        let rendered = form.render(profile.engine);
        assert_eq!(rendered.matches("=  1 ").count(), 2);
        assert!(rendered.contains("A.COD_PRODUTO =  232 "));
        assert!(rendered.contains("q'[:ignored]'"));
        assert!(
            Parameters::new(
                &profile,
                0,
                0,
                false,
                "BEGIN :NEW.id := :OLD.id; END;",
                &Default::default()
            )
            .is_none()
        );
    }

    #[test]
    fn postgres_casts_quotes_and_positional_parameters() {
        let sql = r#"SELECT $10::int - $1, :nome, $1, ':abc', $$:ignore $1$$, "a:$1" -- :skip"#;
        let mut form =
            Parameters::new(&Profile::default(), 0, 0, false, sql, &Default::default()).unwrap();
        assert_eq!(form.fields.len(), 3);
        for ((_, field), value) in form.fields.iter_mut().zip(["10", "-3", "D'Avila"]) {
            *field = value.into();
        }
        assert_eq!(
            form.render(Engine::PostgreSql),
            r#"SELECT  10 ::int -  -3 ,  'D''Avila' ,  -3 , ':abc', $$:ignore $1$$, "a:$1" -- :skip"#
        );
        assert_eq!(literal(Engine::PostgreSql, "'001'"), "'001'");
        assert_eq!(literal(Engine::Oracle, "null"), "NULL");
        assert_eq!(literal(Engine::PostgreSql, r"a\b"), r"E'a\\b'");
    }

    #[test]
    fn selection_script_cancellation_and_reopening_saved_settings() {
        let sql = "SELECT :first; SELECT $2";
        let profile = Profile::default();
        let mut app = App::new(
            &Default::default(),
            Ok(Settings {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        app.settings_writer = Some(|_| Ok(()));
        app.new_tab(None, sql.into(), Some(0));
        app.tab_mut().unwrap().editor.restore_selection([0, 13]);
        app.execute(false);
        let Some(Dialog::Parameters(mut form)) = app.dialog.take() else {
            panic!("missing selection parameters")
        };
        assert_eq!(form.fields, [(String::from(":first"), String::new())]);
        form.fields[0].1 = "discard".into();
        drop(form);
        assert!(app.parameter_values.is_empty());
        app.execute(true);
        let Some(Dialog::Parameters(mut form)) = app.dialog.take() else {
            panic!("missing script parameters")
        };
        assert_eq!(form.fields.len(), 2);
        assert!(form.fields[0].1.is_empty());
        form.fields[0].1 = "123".into();
        form.fields[1].1 = "abc".into();
        app.execute_with_parameters(
            true,
            Some((form.tab, form.connection, &form.sql)),
            Some(&form),
        );
        assert_eq!(app.tab().unwrap().editor.text, sql);
        let settings = Settings {
            profiles: vec![profile.clone()],
            parameter_values: app.parameter_values.clone(),
            ..Default::default()
        };
        let restored = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut app = App::new(&Default::default(), Ok(restored));
        app.new_tab(None, sql.into(), Some(0));
        app.execute(true);
        let Some(Dialog::Parameters(form)) = app.dialog.take() else {
            panic!("must prompt again")
        };
        assert_eq!(form.fields[0].1, "123");
        assert_eq!(form.fields[1].1, "abc");
        app.connections[0].profile.database = "outra".into();
        app.execute(true);
        let Some(Dialog::Parameters(form)) = app.dialog.take() else {
            panic!("missing new connection parameters")
        };
        assert!(form.fields.iter().all(|(_, value)| value.is_empty()));
    }
}
