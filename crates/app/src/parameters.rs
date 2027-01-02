use super::{App, Dialog, Id};
use database::{Engine, Profile, oracle_sql::Kind};
use settings::{ParameterValue, Retention, SqlType};
use std::{collections::HashMap, ops::Range};

pub(super) struct Prepared {
    pub template: String,
    pub binds: Vec<Option<String>>,
    pub private: bool,
}

#[derive(Clone, Copy, Default)]
struct Options {
    kind: SqlType,
    retention: Retention,
}

pub struct Parameters {
    pub(super) origin: Option<database::SessionContext>,
    tab: Id,
    connection: Id,
    script: bool,
    sql: String,
    scope: String,
    fields: Vec<(String, String)>,
    options: Vec<Options>,
    bind: bool,
    dialog_id: u64,
    occurrences: Vec<(Range<usize>, usize)>,
    focus_first: bool,
}

pub(super) fn scope(profile: &Profile) -> String {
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

/// Erasing values must not turn a private field back into an ordinary field.
pub(super) fn clear_values(values: &mut settings::ParameterValues, scope: &str) {
    if let Some(fields) = values.get_mut(scope) {
        fields.retain(|_, entry| match entry {
            ParameterValue::Input {
                retention: Retention::Sensitive | Retention::Forget,
                value,
                ..
            } => {
                *value = None;
                true
            }
            _ => false,
        });
        if fields.is_empty() {
            values.remove(scope);
        }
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
        if !(sql.contains([':', '$'])
            || matches!(profile.engine, Engine::MySql | Engine::SqlServer) && sql.contains('?'))
        {
            return None;
        }
        let engine = profile.engine;
        let scope = scope(profile);
        // Scan only server-side SQL. DELIMITER values can contain markers,
        // and GO n repeats the same source range without adding form fields.
        let server_parts = match engine {
            Engine::MySql => Some(database::mysql_sql::statements(sql)),
            Engine::SqlServer => Some(database::mssql_sql::checked_statements(sql).ok()?),
            _ => None,
        };
        let parts = server_parts
            .as_deref()
            .unwrap_or_else(|| std::slice::from_ref(&sql));
        let mut indices = HashMap::new();
        let mut fields = Vec::new();
        let mut options = Vec::new();
        let mut occurrences = Vec::new();
        let mut positional = 0;
        let mut previous = None;
        for &part in parts {
            if previous == Some(part.as_ptr()) {
                continue;
            }
            previous = Some(part.as_ptr());
            let mut tokens = sql_editor::tokens(engine, part).peekable();
            let mut offset = part.as_ptr() as usize - sql.as_ptr() as usize;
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
                // A bare ? denotes a new argument even when surrounded by named
                // markers. Number these in SQL order for the form and its history.
                let position;
                let name = if matches!(engine, Engine::MySql | Engine::SqlServer) && token == "?" {
                    positional += 1;
                    position = format!("?{positional}");
                    &position[..]
                } else {
                    &sql[start..offset]
                };
                let key = key(name);
                let index = *indices.entry(key.clone()).or_insert_with(|| {
                    let mut option = Options::default();
                    let value = match saved.get(&scope).and_then(|s| s.get(&key)) {
                        Some(ParameterValue::Legacy(v)) => v.clone(),
                        Some(ParameterValue::Input {
                            kind,
                            retention,
                            value,
                        }) => {
                            option = Options {
                                kind: *kind,
                                retention: *retention,
                            };
                            if *retention == Retention::Remember {
                                value.clone().unwrap_or_default()
                            } else {
                                String::new()
                            }
                        }
                        None => String::new(),
                    };
                    options.push(option);
                    fields.push((name.to_owned(), value));
                    fields.len() - 1
                });
                occurrences.push((start..offset, index));
            }
        }
        if fields.is_empty() {
            return None;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut form = Self {
            origin: None,
            tab,
            connection,
            script,
            sql: sql.to_owned(),
            scope,
            fields,
            options,
            bind: false,
            dialog_id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            occurrences,
            focus_first: true,
        };
        form.bind = match engine {
            Engine::SqlServer => {
                !script
                    && form.occurrences.len() <= 2098
                    && matches!(parts, [batch] if mssql_bindable(batch))
            }
            Engine::MySql => matches!(parts, [part] if matches!(
                database::mysql_sql::verb(part).to_ascii_uppercase().as_str(),
                "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "CALL"
            )),
            Engine::Oracle => {
                let first = sql_editor::tokens(engine, sql)
                    .find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment));
                database::oracle_statements(sql).len() == 1
                    && first.is_some_and(|(_, word)| {
                        ["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "WITH"]
                            .iter()
                            .any(|v| word.eq_ignore_ascii_case(v))
                    })
                    && !sql_editor::tokens(engine, sql)
                        .any(|(k, w)| k == Kind::Word && w.eq_ignore_ascii_case("returning"))
            }
            Engine::PostgreSql => {
                restgo_postgres::supports_binds(&form.rewrite(|n, _| format!("${n}")), script)
            }
        };
        Some(form)
    }

    pub(super) fn matches(&self, connection: &super::Connection) -> bool {
        self.scope == scope(&connection.profile)
            && self.origin.as_ref().is_none_or(|origin| {
                connection
                    .live
                    .as_ref()
                    .is_some_and(|live| origin.same_session(&live.info.context))
            })
    }

    pub(super) fn remember(&self, saved: &mut settings::ParameterValues) {
        let values = saved.entry(self.scope.clone()).or_default();
        for ((name, value), option) in self.fields.iter().zip(&self.options) {
            values.insert(
                key(name),
                ParameterValue::Input {
                    kind: option.kind,
                    retention: option.retention,
                    value: (option.retention == Retention::Remember
                        && option.kind != SqlType::Null)
                        .then(|| value.clone()),
                },
            );
        }
    }

    fn rewrite(&self, mut replacement: impl FnMut(usize, usize) -> String) -> String {
        let mut result = String::new();
        let mut previous = 0;
        for (n, (range, index)) in self.occurrences.iter().enumerate() {
            result.push_str(&self.sql[previous..range.start]);
            // A negative value after a minus operator must not start a line comment.
            result.push(' ');
            result.push_str(&replacement(n + 1, *index));
            result.push(' ');
            previous = range.end;
        }
        result.push_str(&self.sql[previous..]);
        result
    }

    fn validate(&self) -> Result<(), String> {
        let mut bytes = 0usize;
        for (_, i) in &self.occurrences {
            bytes = bytes.saturating_add(self.fields[*i].1.len());
        }
        if bytes > 16 * 1024 * 1024 || self.occurrences.len() > 32767 {
            return Err("Parâmetros grandes demais. Divida o comando em partes menores.".into());
        }
        for ((name, value), option) in self.fields.iter().zip(&self.options) {
            let v = value.trim();
            if value.contains('\0') {
                return Err(format!("{name} contém caractere nulo."));
            }
            match option.kind {
                SqlType::Number if !numeric(v) => {
                    return Err(format!("{name} exige um número com ponto decimal."));
                }
                SqlType::Date if !date(v) => {
                    return Err(format!("{name} exige uma data válida em AAAA-MM-DD."));
                }
                SqlType::Auto if v.is_empty() => {
                    return Err(format!("Preencha {name} ou escolha NULL."));
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn prepare(&self, engine: Engine) -> Result<(String, Prepared), String> {
        self.validate()?;
        if engine == Engine::SqlServer {
            for ((name, value), option) in self.fields.iter().zip(&self.options) {
                let text = value.trim();
                if matches!(option.kind, SqlType::Number | SqlType::Auto)
                    && numeric(text)
                    && !text.contains(['e', 'E'])
                    && mssql_precision(text).0 > 38
                {
                    return Err(format!(
                        "{name} excede os 38 dígitos de precisão do SQL Server. Use Texto para manter o valor original."
                    ));
                }
            }
        }
        let mut binds = Vec::new();
        let sql = self.rewrite(|n, i| {
            let raw = &self.fields[i].1;
            let kind = self.options[i].kind;
            if !self.bind {
                return typed_literal(engine, kind, raw);
            }
            let v = raw.trim();
            let number = kind == SqlType::Number || (kind == SqlType::Auto && numeric(v));
            let value = match kind {
                SqlType::Null => None,
                SqlType::Auto if v.eq_ignore_ascii_case("NULL") => None,
                SqlType::Text => Some(raw.clone()),
                SqlType::Auto if !number => Some(unquote(engine, raw)),
                _ => Some(v.to_owned()),
            };
            binds.push(value);
            match engine {
                Engine::PostgreSql if number => {
                    let ty = if kind == SqlType::Auto && v.parse::<i32>().is_ok() {
                        "integer"
                    } else if kind == SqlType::Auto && v.parse::<i64>().is_ok() {
                        "bigint"
                    } else {
                        "numeric"
                    };
                    format!("${n}::{ty}")
                }
                Engine::PostgreSql if kind == SqlType::Date => format!("${n}::date"),
                Engine::PostgreSql if kind == SqlType::Text => format!("${n}::text"),
                Engine::PostgreSql => format!("${n}"),
                Engine::Oracle if number => {
                    format!("TO_NUMBER(REPLACE(:{n},'.',SUBSTR(TO_CHAR(0.5,'FM0D0'),2,1)))")
                }
                Engine::Oracle if kind == SqlType::Date => format!("TO_DATE(:{n},'FXYYYY-MM-DD')"),
                Engine::Oracle => format!(":{n}"),
                Engine::MySql if kind == SqlType::Date => "CAST(? AS DATE)".into(),
                Engine::MySql if number && v.contains('.') && !v.contains(['e', 'E']) => {
                    let scale = v.split_once('.').unwrap().1.len();
                    let precision = v.bytes().filter(u8::is_ascii_digit).count();
                    if precision <= 65 && scale <= 30 {
                        format!("CAST(? AS DECIMAL({precision},{scale}))")
                    } else {
                        "?".into()
                    }
                }
                // MySQL infers the parameter type from its context. In particular
                // LIMIT and OFFSET accept a marker but not a CAST expression.
                Engine::MySql => "?".into(),
                Engine::SqlServer if kind == SqlType::Date => format!("CONVERT(date, @P{n}, 23)"),
                Engine::SqlServer if number => {
                    let ty = if v.parse::<i32>().is_ok() {
                        "int".to_owned()
                    } else if v.parse::<i64>().is_ok() {
                        "bigint".to_owned()
                    } else if v.contains(['e', 'E']) {
                        "float".to_owned()
                    } else {
                        let (precision, scale) = mssql_precision(v);
                        format!("decimal({precision},{scale})")
                    };
                    // TOP also accepts expressions when parenthesized.
                    format!("(CAST(@P{n} AS {ty}))")
                }
                Engine::SqlServer => format!("@P{n}"),
            }
        });
        if !binds.is_empty()
            && engine == Engine::PostgreSql
            && !restgo_postgres::supports_binds(&sql, self.script)
        {
            return Err("O comando tipado excede a análise do driver. Reduza a instrução ou execute o script em modo literal.".into());
        }
        Ok((
            sql,
            Prepared {
                template: self.sql.clone(),
                binds,
                private: self
                    .options
                    .iter()
                    .any(|o| o.retention == Retention::Sensitive),
            },
        ))
    }

    #[cfg(test)]
    fn render(&self, engine: Engine) -> String {
        self.rewrite(|_, i| typed_literal(engine, self.options[i].kind, &self.fields[i].1))
    }
}

fn numeric(value: &str) -> bool {
    value.bytes().any(|c| c.is_ascii_digit()) && value.parse::<f64>().is_ok()
}

// sp_executesql introduces its own scope. Do not move a session change or
// creation of a temporary table into that scope. Preserve native @Pn names.
fn mssql_bindable(batch: &str) -> bool {
    let verb = database::mssql_sql::verb(batch).to_ascii_uppercase();
    if !matches!(
        verb.as_str(),
        "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE"
    ) {
        return false;
    }
    let mut started = false;
    let mut ended = false;
    for (kind, text) in database::mssql_sql::tokens(batch) {
        if matches!(kind, Kind::Space | Kind::Comment) {
            continue;
        }
        if text == ";" {
            ended = started;
            continue;
        }
        if ended {
            return false;
        }
        started = true;
        if kind != Kind::Word {
            continue;
        }
        if text.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("@p"))
            && text.len() > 2
            && text[2..].bytes().all(|b| b.is_ascii_digit())
        {
            return false;
        }
        match text.to_ascii_uppercase().as_str() {
            "INTO" if matches!(verb.as_str(), "SELECT" | "WITH") => return false,
            "SET" if !matches!(verb.as_str(), "UPDATE" | "WITH" | "MERGE") => return false,
            "CREATE" | "ALTER" | "DROP" | "USE" | "DECLARE" | "EXEC" | "EXECUTE" => return false,
            _ => {}
        }
    }
    true
}

fn mssql_precision(value: &str) -> (usize, usize) {
    let digits = value.trim_start_matches(['+', '-']);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    (
        (int.trim_start_matches('0').len() + frac.len()).max(1),
        frac.len(),
    )
}

fn date(value: &str) -> bool {
    if !value.is_ascii()
        || value.len() != 10
        || &value[4..5] != "-"
        || &value[7..8] != "-"
        || value.matches('-').count() != 2
        || !value.bytes().all(|b| b.is_ascii_digit() || b == b'-')
    {
        return false;
    }
    let Ok(year) = value[..4].parse::<u16>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<u8>() else {
        return false;
    };
    let Ok(day) = value[8..].parse::<u8>() else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let max = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    year > 0 && day > 0 && day <= max
}

fn typed_literal(engine: Engine, kind: SqlType, raw: &str) -> String {
    match kind {
        SqlType::Auto => literal(engine, raw),
        SqlType::Text => quote(engine, raw),
        SqlType::Number => raw.trim().into(),
        SqlType::Date if engine == Engine::SqlServer => {
            format!("CONVERT(date, N'{}', 23)", raw.trim())
        }
        SqlType::Date => format!("DATE '{}'", raw.trim()),
        SqlType::Null => "NULL".into(),
    }
}

fn unquote(engine: Engine, value: &str) -> String {
    let mut text = value.trim();
    if engine == Engine::SqlServer {
        text = text.strip_prefix(['N', 'n']).unwrap_or(text);
    }
    text.strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .map(|s| s.replace("''", "'"))
        .unwrap_or_else(|| value.to_string())
}

fn literal(engine: Engine, value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("NULL") {
        return "NULL".into();
    }
    if numeric(trimmed) {
        return trimmed.into();
    }
    quote(engine, &unquote(engine, value))
}

fn quote(engine: Engine, value: &str) -> String {
    if engine == Engine::SqlServer {
        return database::mssql_sql::literal(value);
    }
    if engine == Engine::MySql {
        return database::mysql_sql::literal(value);
    }
    let escaped = value.replace('\'', "''");
    if engine == Engine::PostgreSql && escaped.contains('\\') {
        format!("E'{}'", escaped.replace('\\', "\\\\"))
    } else {
        format!("'{escaped}'")
    }
}

fn select<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    value: &mut T,
    list: &[(T, &'static str)],
) {
    let label = list
        .iter()
        .find(|(v, _)| *v == *value)
        .map_or("", |(_, label)| *label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .width(if id == "tipo" { 100. } else { 122. })
        .show_ui(ui, |ui| {
            for &(item, caption) in list {
                ui.selectable_value(value, item, caption);
            }
        });
}

impl Prepared {
    pub fn mask(event: &mut database::Event) {
        match event {
            database::Event::Finished(result) if !result.notices.is_empty() => {
                result.notices = "Mensagens do servidor ocultas devido a parâmetro sensível. Confira a transação.".into();
            }
            database::Event::Disconnected(msg) => *msg="Conexão perdida. Mensagem protegida por conter parâmetros sensíveis. Confira o resultado antes de repetir.".into(),
            database::Event::Error(msg) => *msg="Falha ao executar o comando com parâmetro sensível. Detalhes do servidor ocultos. Confira o estado da transação.".into(),
            _ => {}
        }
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
        let mut clear = false;
        let modal = ui::dialog(ctx, egui::Id::unique("sql-parameters"), 640., |ui| {
            theme::color_profile(ui, accent);
            ui.label(egui::RichText::new("Parâmetros da consulta").font(theme::bold(20.)));
            ui.weak(if params.bind {
                "Valores enviados separadamente pelo driver. Texto preserva zeros à esquerda. Data usa AAAA-MM-DD."
            } else {
                "Este comando usa substituição por literais. O SQL enviado ao servidor contém os valores. O histórico mantém os marcadores."
            });
            egui::ScrollArea::vertical()
                .max_height((ui::dialog_body_height(ctx) - 126.).clamp(72., 400.))
                .show(ui, |ui| {
                    let longest = params
                        .fields
                        .iter()
                        .map(|(name, _)| name.chars().count())
                        .max()
                        .unwrap_or_default() as f32;
                    let label_width = (longest * 8. + 8.)
                        .max(64.)
                        .min(ui.available_width() * 0.26);
                    ui.spacing_mut().item_spacing.y = 8.;
                    for (index, ((name, value), option)) in params
                        .fields
                        .iter_mut()
                        .zip(&mut params.options)
                        .enumerate()
                    {
                        let narrow = ui.available_width() < 470.;
                        ui.push_id((params.dialog_id, index), |ui| {
                            ui.horizontal(|ui| {
                                let (_, label) = ui.allocate_space(egui::vec2(label_width, 0.));
                                let focus = std::mem::take(&mut params.focus_first);
                                let id = ui.make_persistent_id(("parameter", name.as_str()));
                                let width = (ui.available_width() - if narrow { 0. } else { 252. })
                                    .max(68.);
                                let response = ui
                                    .add_enabled_ui(option.kind != SqlType::Null, |ui| {
                                        ui.set_width(width);
                                        if option.retention == Retention::Sensitive {
                                            egui::TextEdit::singleline(value)
                                                .id(id)
                                                .password(true)
                                                .hint_text("Valor sensível")
                                                .desired_width(width)
                                                .show(ui)
                                                .response
                                        } else {
                                            ui::dialog_text_field(ui, id, value, "Valor", focus)
                                                .response
                                        }
                                    })
                                    .inner;
                                let label = egui::Rect::from_x_y_ranges(
                                    label.x_range(),
                                    response.rect.y_range(),
                                );
                                ui.put(
                                    label,
                                    egui::Label::new(
                                        egui::RichText::new(name.as_str()).monospace(),
                                    )
                                    .truncate()
                                    .halign(egui::Align::Min),
                                )
                                .on_hover_text(name.as_str());
                                if focus {
                                    response.request_focus();
                                }
                                run |= response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if !narrow {
                                    option.show(ui);
                                }
                            });
                            if narrow {
                                ui.horizontal(|ui| option.show(ui));
                            }
                        });
                    }
                });
            ui.separator();
            let issue = params.validate().err();
            let ready = issue.is_none();
            if let Some(issue) = issue {
                ui.weak(issue);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                run |= ui
                    .add_enabled_ui(ready, |ui| {
                        ui::action(ui, theme::Icon::Play, "Executar", ui::Kind::Primary).clicked()
                    })
                    .inner;
                if ui::action(ui, theme::Icon::X, "Cancelar", ui::Kind::Plain).clicked() {
                    ui.close();
                }
                clear = ui.button("Limpar valores deste perfil").clicked();
            });
            run &= ready;
        });
        if clear {
            clear_values(&mut self.parameter_values, &params.scope);
            for (_, value) in &mut params.fields {
                value.clear();
            }
            params.focus_first = true;
            params.dialog_id = params.dialog_id.wrapping_add(1 << 32);
            self.persist();
        } else if run {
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

impl Options {
    fn show(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 6.;
        select(
            ui,
            "tipo",
            &mut self.kind,
            &[
                (SqlType::Auto, "Automático"),
                (SqlType::Text, "Texto"),
                (SqlType::Number, "Número"),
                (SqlType::Date, "Data"),
                (SqlType::Null, "NULL"),
            ],
        );
        select(
            ui,
            "memória",
            &mut self.retention,
            &[
                (Retention::Remember, "Lembrar"),
                (Retention::Forget, "Não lembrar"),
                (Retention::Sensitive, "Sensível"),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::Settings;

    #[test]
    fn protected_query_only_sends_secret_as_bind_and_keeps_template_in_both_histories() {
        use crate::model::{Catalog, Command, Event, Output, Session};
        use std::{cell::RefCell, rc::Rc};
        #[derive(Clone, Default)]
        struct Worker(Rc<RefCell<Option<Event>>>);
        impl database::DatabaseSession for Worker {
            fn send(&self, command: Command) -> Result<(), String> {
                match command {
                    Command::Interactive { sql, delivery, .. } => {
                        assert!(!sql.contains("example-secret"));
                        assert_eq!(delivery.binds, [Some("example-secret".into())]);
                        *self.0.borrow_mut() = Some(Event::Error("example-secret".into()));
                    }
                    Command::CheckTransaction => {
                        *self.0.borrow_mut() = Some(Event::TransactionOpen(false));
                    }
                    _ => panic!("unexpected command"),
                }
                Ok(())
            }
            fn send_with_autocommit(&self, command: Command, _: bool) -> Result<(), String> {
                self.send(command)
            }
            fn try_recv(&self) -> Option<Event> {
                self.0.borrow_mut().take()
            }
            fn cancel(&self) {}
        }
        let mut app = App::new(
            &Default::default(),
            Ok(Settings {
                profiles: vec![Profile::default()],
                ..Default::default()
            }),
        );
        app.settings_writer = Some(|s| {
            assert!(
                !serde_json::to_string(&s.parameter_values)
                    .unwrap()
                    .contains("example-secret")
            );
            Ok(())
        });
        let scope = scope(&app.connections[0].profile);
        app.sql_libraries.entry(scope.clone()).or_default().days = 7;
        app.connections[0].connecting = Some(Session::with_catalog(Catalog::default()));
        app.poll();
        app.connections[0].live.as_mut().unwrap().session =
            Session::fixture(Engine::PostgreSql, Worker::default());
        app.new_tab(
            None,
            "INSERT INTO t VALUES(1);\nCOPY t FROM STDIN".into(),
            Some(0),
        );
        app.execute(true);
        assert!(app.notice.take().unwrap().starts_with("Linha 2"));
        assert!(app.history.is_empty());
        let sql = "SELECT :password";
        app.tab_mut().unwrap().editor.text = sql.to_owned().into();
        app.execute(false);
        let Some(Dialog::Parameters(mut form)) = app.dialog.take() else {
            panic!("expected parameters")
        };
        form.fields[0].1 = "example-secret".into();
        form.options[0].retention = Retention::Sensitive;
        app.execute_with_parameters(false, Some((form.tab, 0, &form.sql)), Some(&form));
        app.poll();
        assert!(
            matches!(&app.tab().unwrap().output, Output::Error(msg) if !msg.contains("example-secret"))
        );
        assert_eq!(app.history[0].sql, sql);
        assert_eq!(app.sql_libraries[&scope].entries[0].sql, sql);
        app.execute(false);
        let Some(Dialog::Parameters(form)) = app.dialog.take() else {
            panic!("expected new prompt")
        };
        assert!(form.fields[0].1.is_empty());
        assert!(form.options[0].retention == Retention::Sensitive);
        app.connections[0].live = None;
        app.execute_with_parameters(false, Some((form.tab, 0, &form.sql)), Some(&form));
        assert!(
            app.notice
                .as_deref()
                .is_some_and(|msg| msg.contains("conexão mudou"))
        );
        assert_eq!(app.history.len(), 1);
    }

    #[test]
    fn sensitive_input_is_never_remembered_or_inserted_into_editor_history() {
        for engine in Engine::ALL {
            let profile = Profile {
                engine,
                ..Default::default()
            };
            let sql = "SELECT :name, :amount, :birth, :hidden, :none, :name FROM t";
            let mut p = Parameters::new(&profile, 1, 0, false, sql, &Default::default()).unwrap();
            for (i, (k, v)) in [
                (SqlType::Text, "001"),
                (SqlType::Number, "12345678901234567890.012345"),
                (SqlType::Date, "2024-02-29"),
                (SqlType::Text, "fake-secret"),
                (SqlType::Null, "unused"),
            ]
            .into_iter()
            .enumerate()
            {
                p.options[i].kind = k;
                p.fields[i].1 = v.into();
            }
            p.options[1].retention = Retention::Forget;
            p.options[3].retention = Retention::Sensitive;
            let (sent, prepared) = p.prepare(engine).unwrap();
            assert!(!sent.contains("fake-secret"));
            assert!(prepared.private);
            assert_eq!(prepared.template, sql);
            assert_eq!(prepared.binds[0], prepared.binds[5]);
            assert_eq!(prepared.binds[4], None);
            let mut saved = Default::default();
            p.remember(&mut saved);
            let raw = serde_json::to_string(&saved).unwrap();
            assert!(
                !raw.contains("fake-secret")
                    && !raw.contains("123456789")
                    && !raw.contains("unused")
            );
            let p = Parameters::new(&profile, 1, 0, false, sql, &saved).unwrap();
            assert_eq!(p.fields[0].1, "001");
            assert!(p.fields[3].1.is_empty() && p.options[3].retention == Retention::Sensitive);
            clear_values(&mut saved, &p.scope);
            let p = Parameters::new(&profile, 1, 0, false, sql, &saved).unwrap();
            assert!(p.fields.iter().all(|(_, v)| v.is_empty()));
            assert!(p.options[3].retention == Retention::Sensitive);
            assert!(!date("2026-02-29"));
        }
    }

    #[test]
    fn mssql_binds_never_change_go_count_or_lifetime_of_temporary_tables() {
        let engine = Engine::SqlServer;
        let profile = Profile {
            engine,
            ..Default::default()
        };
        for sql in ["SELECT 1\nGO :count", "SELECT 1\nGO ?"] {
            assert!(Parameters::new(&profile, 1, 0, true, sql, &Default::default()).is_none());
            assert!(database::mssql_sql::checked_statements(sql).is_err());
        }
        for sql in [
            "SELECT :name AS n INTO #tmp",
            "SELECT :name; CREATE TABLE #t(x int)",
            "SELECT :name\nUSE dbear",
        ] {
            let mut form =
                Parameters::new(&profile, 1, 0, false, sql, &Default::default()).unwrap();
            form.fields[0].1 = "O'Brien".into();
            let (rendered, prepared) = form.prepare(engine).unwrap();
            assert!(prepared.binds.is_empty(), "{sql}");
            assert!(rendered.contains("N'O''Brien'"));
        }
    }

    #[test]
    fn mssql_binds_keep_variables_comments_and_exact_parameter_types() {
        let engine = Engine::SqlServer;
        let profile = Profile {
            engine,
            ..Default::default()
        };
        let sql = "SELECT @v, @@VERSION, :name, :NAME, ?, ?, :day, :n, @old, [?:no], N'?:no @P1' /* ? /* :no */ */";
        let mut p = Parameters::new(&profile, 1, 0, false, sql, &Default::default()).unwrap();
        assert_eq!(
            p.fields.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            [":name", "?1", "?2", ":day", ":n"]
        );
        for ((_, field), v) in
            p.fields
                .iter_mut()
                .zip(["N'D''Ávila'", "2", "12.300", "2024-02-29", "NULL"])
        {
            *field = v.into();
        }
        p.options[3].kind = SqlType::Date;
        let (sent, prepared) = p.prepare(engine).unwrap();
        assert_eq!(prepared.template, sql);
        assert_eq!(prepared.binds.len(), 6);
        assert_eq!(prepared.binds[0].as_deref(), Some("D'Ávila"));
        assert_eq!(prepared.binds[0], prepared.binds[1]);
        assert_eq!(prepared.binds[5], None);
        assert!(sent.contains("SELECT @v, @@VERSION,  @P1 ,  @P2 "));
        assert!(sent.contains("CAST(@P3 AS int)"));
        assert!(sent.contains("CAST(@P4 AS decimal(5,3))"));
        assert!(sent.contains("CONVERT(date, @P5, 23)"));
        assert!(!sent.contains("Ávila"));
        p.fields[2].1 = "0.000000000000000000000000000000000000001".into();
        assert!(p.prepare(engine).is_err());
    }

    #[test]
    fn mssql_parameter_fallback_is_unicode_safe_and_does_not_duplicate_go_inputs() {
        let engine = Engine::SqlServer;
        let profile = Profile {
            engine,
            ..Default::default()
        };
        assert!(
            Parameters::new(
                &profile,
                1,
                0,
                false,
                "SELECT @v, @@version, geography::Point(1,2,4326), [a]]?], N':no' -- ?",
                &Default::default()
            )
            .is_none()
        );
        for (sql, script, n) in [
            ("SELECT @p1, ?", false, 1),
            ("DECLARE @x nvarchar(100) = :x; SELECT @x", false, 1),
            ("SELECT ?\nGO 2\nSELECT :x", true, 3),
            ("SELECT :x\nGO\nSELECT ?", false, 2),
        ] {
            let mut p = Parameters::new(&profile, 1, 0, script, sql, &Default::default()).unwrap();
            assert_eq!(p.fields.len(), if n > 1 { 2 } else { 1 });
            for (_, value) in &mut p.fields {
                *value = "aç'ão\nGO\n;--".into();
            }
            let (sent, prepared) = p.prepare(engine).unwrap();
            assert!(prepared.binds.is_empty());
            assert!(sent.contains("N'aç''ão\nGO\n;--'"));
            assert_eq!(
                database::mssql_sql::checked_statements(&sent)
                    .unwrap()
                    .len(),
                n
            );
        }
    }

    #[test]
    fn mysql_binds_keep_session_variables_and_number_each_question_mark() {
        let engine = Engine::MySql;
        let profile = Profile {
            engine,
            ..Default::default()
        };
        let sql = r#"SELECT @local := :name, @@sql_mode, `?:col`, '? :ignore\'?', ":x", :NAME, ? # ?
            FROM t WHERE k = ? LIMIT ?"#;
        let mut form = Parameters::new(&profile, 1, 0, false, sql, &Default::default()).unwrap();
        assert_eq!(
            form.fields
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            [":name", "?1", "?2", "?3"]
        );
        for ((_, field), value) in form.fields.iter_mut().zip(["O'Hara", "12.45", "1", "50"]) {
            *field = value.into();
        }
        let (sent, prepared) = form.prepare(engine).unwrap();
        assert!(sent.contains("@local :=  ? ") && sent.contains("@@sql_mode"));
        assert!(sent.contains("CAST(? AS DECIMAL(4,2))"));
        assert!(sent.contains("LIMIT  ?"));
        assert_eq!(prepared.template, sql);
        assert_eq!(
            prepared.binds,
            ["O'Hara", "O'Hara", "12.45", "1", "50"].map(|v| Some(v.into()))
        );
        let mut saved = Default::default();
        form.remember(&mut saved);
        let restored = Parameters::new(&profile, 1, 0, false, sql, &saved).unwrap();
        assert_eq!(form.fields, restored.fields);
        let delimiter_sql = "DELIMITER ??\nSELECT :name??\nDELIMITER ;";
        let custom = Parameters::new(&profile, 1, 0, true, delimiter_sql, &saved).unwrap();
        assert_eq!(custom.fields.len(), 1);
        assert_eq!(
            custom.prepare(engine).unwrap().0,
            "DELIMITER ??\nSELECT  ? ??\nDELIMITER ;"
        );
        let sql = "SELECT :a; SELECT ?";
        let mut form = Parameters::new(&profile, 1, 0, true, sql, &saved).unwrap();
        form.fields[0].1 = "\\'".into();
        let (sent, prepared) = form.prepare(engine).unwrap();
        assert!(sent.contains("_utf8mb4 X'5C27'"));
        assert!(prepared.binds.is_empty());
    }

    #[test]
    fn fallback_distinguishes_text_literal_and_null_and_preserves_script() {
        let sql = "BEGIN; INSERT INTO t VALUES (:v, :n); COMMIT;";
        let mut p =
            Parameters::new(&Profile::default(), 1, 0, true, sql, &Default::default()).unwrap();
        p.options[0].kind = SqlType::Text;
        p.fields[0].1 = "NULL".into();
        p.options[1].kind = SqlType::Null;
        let (sent, prepared) = p.prepare(Engine::PostgreSql).unwrap();
        assert!(sent.contains("'NULL'") && sent.contains(",  NULL "));
        assert!(prepared.binds.is_empty());
        assert_eq!(prepared.template, sql);
    }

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
        #[cfg(windows)]
        let restored = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        #[cfg(not(windows))]
        let restored = settings;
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
