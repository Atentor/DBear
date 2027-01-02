use super::{Connection, Engine, Report, ResultSet, Ui};
mod mssql;
mod mysql;
pub(crate) fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
pub(crate) fn literal(s: &str, pg: bool) -> String {
    let s = s.replace('\'', "''");
    if pg && s.contains('\\') {
        format!("E'{}'", s.replace('\\', "\\\\"))
    } else {
        format!("'{s}'")
    }
}

use data_grid::DataGrid;
use database::SessionContext;
use theme::Icon;
use ui::{Kind, action};

type Row = Vec<Option<String>>;

struct BatchItem {
    report: Report,
    source: Row,
    sql: String,
}

#[derive(Default)]
pub(super) struct Actions {
    entry: String,
    role: String,
    host: String,
    scope: usize,
    privilege: usize,
    revoke: bool,
    choice: usize,
    selected: Option<(Report, Row)>,
    form_id: u64,
    session: Option<SessionContext>,
    queue: Vec<BatchItem>,
}

struct Target<'a> {
    context: &'a SessionContext,
    version: u32,
    read_only: bool,
    role_bytes: usize,
}

impl Target<'_> {
    fn pg(&self) -> bool {
        self.context.engine == Engine::PostgreSql
    }

    fn role_valid(&self, name: &str) -> bool {
        if self.context.engine == Engine::SqlServer {
            return valid_name(name)
                && name.encode_utf16().count() <= 128
                && !matches!(
                    name.trim().to_ascii_lowercase().as_str(),
                    "public" | "dbo" | "guest" | "information_schema" | "sys"
                );
        }
        valid_name(name) && name.len() <= self.role_bytes && !name.eq_ignore_ascii_case("PUBLIC")
    }

    fn accepts(&self, report: Report, row: &Row) -> bool {
        let key = cell(row, 0);
        if !valid_name(key) {
            return false;
        }
        match report {
            Report::Settings if self.context.engine == Engine::SqlServer => {
                key.encode_utf16().count() <= 128 && cell(row, 1).parse::<u32>().is_ok()
            }
            Report::Settings => {
                !key.starts_with('_')
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
            }
            Report::Roles if self.context.engine == Engine::MySql => {
                mysql::account(cell(row, 1), cell(row, 2)).is_some()
            }
            Report::Grants if self.context.engine == Engine::MySql => {
                mysql::account(cell(row, 3), cell(row, 4)).is_some()
                    && mysql::account(cell(row, 5), cell(row, 6)).is_some()
            }
            Report::Roles => true,
            Report::Grants => valid_name(cell(row, 1)),
            Report::Constraints | Report::Structure => {
                valid_name(&self.context.schema) && valid_name(cell(row, 1))
            }
            Report::Access | Report::Tables | Report::Indexes | Report::Partitions => {
                key == self.context.schema
                    && valid_name(cell(row, 1))
                    && (report != Report::Partitions || self.pg() || valid_name(cell(row, 2)))
            }
            _ => false,
        }
    }
}

fn cell(row: &Row, index: usize) -> &str {
    row.get(index)
        .and_then(Option::as_deref)
        .unwrap_or_default()
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.chars().any(char::is_control)
}

fn qualified(schema: &str, object: &str) -> String {
    format!("{}.{}", ident(schema), ident(object))
}

impl Actions {
    // Each supported report has a SELECT-only route for protected profiles.
    pub(super) fn available(report: Report, _engine: Engine, _read_only: bool) -> bool {
        matches!(
            report,
            Report::Settings
                | Report::Roles
                | Report::Grants
                | Report::Access
                | Report::Tables
                | Report::Indexes
                | Report::Partitions
                | Report::Constraints
                | Report::Structure
        )
    }

    pub(super) fn hint(report: Report, engine: Engine) -> &'static str {
        match (report, engine) {
            (Report::Settings, Engine::SqlServer) => {
                "Compare valores configurados e em uso. sp_configure altera a instância inteira."
            }
            (Report::Tables, Engine::SqlServer) => {
                "Contagem, propriedades das estatísticas, UPDATE STATISTICS e DBCC CHECKTABLE."
            }
            (Report::Partitions, Engine::SqlServer) => {
                "Confira limites, esquema de partição, compressão e páginas ocupadas."
            }
            (Report::Top, Engine::SqlServer) => {
                "Até 300 instruções do banco no cache de planos. Δ compara amostras desde a última compilação."
            }
            (Report::Backups, Engine::SqlServer) => {
                "Histórico de backup do banco em msdb. Valide a recuperação em uma instância isolada."
            }
            (Report::Replica, Engine::SqlServer) => {
                "Grupos de disponibilidade Always On e estado das réplicas visíveis."
            }
            (Report::Audit, Engine::SqlServer) => {
                "Auditorias registradas na instância e estado de gravação de cada destino."
            }
            (Report::Access, Engine::SqlServer) => {
                "Permissões explícitas por objeto e coluna. Confira DENY, concessões indiretas e papéis."
            }
            (Report::Settings, Engine::MySql) => {
                "Confira as variáveis do servidor e prepare SET ou RESET PERSIST."
            }
            (Report::Tables, Engine::MySql) => "Contagem, estatísticas, CHECK e OPTIMIZE TABLE.",
            (Report::Backups, Engine::MySql) => {
                "Confira a retenção do binlog e valide o backup em uma restauração isolada."
            }
            (Report::Audit, Engine::MySql) => {
                "Configuração de logs do MySQL. A leitura dos arquivos depende do servidor."
            }
            (Report::Top, Engine::MySql) => {
                "Até 300 digests por tempo acumulado no Performance Schema. Δ leituras indica as linhas examinadas."
            }
            (Report::Settings, Engine::PostgreSql) => {
                "Confira o valor efetivo ou prepare SET e RESET por escopo."
            }
            (Report::Settings, _) => {
                "Confira o valor efetivo ou prepare uma alteração de sessão, memória ou SPFILE."
            }
            (Report::Roles, _) => {
                "Confira privilégios e associações ou prepare concessões por papel."
            }
            (Report::Grants, _) => "Identifique a origem da associação e revise vínculos diretos.",
            (Report::Access, _) => "Consulte permissões e monte um lote de GRANT ou REVOKE.",
            (Report::Tables, Engine::PostgreSql) => "Contagem, estatísticas, ANALYZE e VACUUM.",
            (Report::Tables, _) => "Contagem e manutenção de estatísticas com DBMS_STATS.",
            (Report::Indexes, _) => {
                "Confira a definição, o uso e as opções de manutenção do índice."
            }
            (Report::Partitions, Engine::PostgreSql) => {
                "Confira a relação pai, o intervalo e o espaço ocupado."
            }
            (Report::Partitions, _) => "Contagem e estatísticas da partição selecionada.",
            (Report::Constraints, _) => {
                "Confira colunas e referências ou prepare a validação de uma constraint."
            }
            (Report::Structure, _) => {
                "Consulte a distribuição da coluna e as estatísticas disponíveis."
            }
            (Report::Top, _) => {
                "Até 300 líderes por tempo acumulado. Δ compara as duas últimas coletas."
            }
            (Report::Backups, Engine::PostgreSql) => {
                "O arquivamento WAL não comprova uma cópia recuperável."
            }
            (Report::Backups, _) => {
                "Histórico RMAN. Valide a recuperação em uma restauração isolada."
            }
            (Report::Replica, _) => {
                "Valores nulos não indicam atraso zero. Confira o horário da coleta."
            }
            (Report::Jobs | Report::Runs, Engine::PostgreSql) => {
                "Requer pg_cron e acesso aos jobs."
            }
            (Report::Audit, Engine::PostgreSql) => {
                "Configuração de logs e pgAudit. O acesso aos logs depende da infraestrutura."
            }
            (Report::Inventory, _) => {
                "Identidade da sessão auxiliar. O editor pode usar parâmetros e papéis diferentes."
            }
            _ => "A coleta é limitada aos registros visíveis nesta conexão.",
        }
    }

    pub(super) fn pending(&self) -> usize {
        self.queue.len()
    }

    pub(super) fn clear_selection(&mut self) {
        *self = Self {
            // Keep egui's text undo history local to one editable selection.
            form_id: self
                .form_id
                .wrapping_add(u64::from(self.selected.is_some())),
            session: self.session.take(),
            queue: std::mem::take(&mut self.queue),
            ..Default::default()
        };
    }

    fn bind(&mut self, scope: &SessionContext) {
        if self
            .session
            .as_ref()
            .is_none_or(|session| !session.same_session(scope))
        {
            *self = Self {
                form_id: self.form_id.wrapping_add(1),
                session: Some(scope.clone()),
                ..Default::default()
            };
        }
    }

    fn select(&mut self, report: Report, row: &Row, target: &Target<'_>) {
        if self
            .selected
            .as_ref()
            .is_some_and(|(r, last)| *r == report && last == row)
        {
            return;
        }
        self.clear_selection();
        self.selected = Some((report, row.clone()));
        match report {
            Report::Settings => {
                self.scope = (0..4).find(|&i| scope_allowed(target, row, i)).unwrap_or(0);
            }
            Report::Access if target.context.engine == Engine::SqlServer => {
                if target.role_valid(cell(row, 2)) {
                    self.role = cell(row, 2).into();
                }
                self.privilege = mssql::rights(row)
                    .iter()
                    .position(|p| *p == cell(row, 3))
                    .unwrap_or(0);
            }
            Report::Access if target.context.engine == Engine::MySql => {
                if let Some((user, host)) = mysql::grantee(cell(row, 2)) {
                    self.role = user.into();
                    self.host = host.into();
                }
                self.privilege = mysql::RIGHTS
                    .iter()
                    .position(|p| *p == cell(row, 3))
                    .unwrap_or(0);
            }
            Report::Access => {
                if target.role_valid(cell(row, 2)) {
                    self.role = cell(row, 2).into();
                }
                self.privilege = rights(row, target.pg())
                    .iter()
                    .position(|p| *p == cell(row, 3))
                    .unwrap_or(0);
            }
            _ => {}
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        c: &Connection,
        report: Report,
        set: &ResultSet,
        selected: Option<usize>,
        grid: &DataGrid,
    ) -> Option<String> {
        if !Self::available(report, c.profile.engine, c.profile.read_only) {
            return None;
        }
        let Some(live) = &c.live else {
            self.clear_selection();
            ui.weak("Reconecte o perfil para conferir o destino.");
            return None;
        };
        self.bind(&live.info.context);
        if grid.masked_count() > 0 {
            // A draft, its title, or even the generated SQL might reveal a masked value.
            self.clear_selection();
            ui.weak("Desative as máscaras das colunas para preparar ou revisar SQL.");
            return None;
        }
        let target = Target {
            context: &live.info.context,
            version: live.catalog.server_version_num,
            read_only: c.profile.read_only,
            role_bytes: match c.profile.engine {
                Engine::PostgreSql => 63,
                Engine::MySql => 32,
                Engine::SqlServer => 128,
                Engine::Oracle if live.catalog.oracle_compatible.is_some_and(|v| v >= 120200) => {
                    128
                }
                Engine::Oracle => 30,
            },
        };
        let row = selected.and_then(|i| set.rows.get(i));
        if let Some(row) = row {
            if target.context.engine != c.profile.engine || !target.accepts(report, row) {
                self.clear_selection();
                ui.colored_label(
                    ui::palette(ui).warning,
                    "Alvo incompleto ou fora do schema. Atualize a coleta.",
                );
                return None;
            }
            self.select(report, row, &target);
        } else {
            self.clear_selection();
        }
        ui.push_id(("maintenance", report, self.form_id), |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6., 6.);
            let mut script = None;
            if let Some(row) = row {
                header(ui, report, row, &target);
                script = match report {
                    Report::Settings => self.settings(ui, &target, row),
                    Report::Roles | Report::Grants | Report::Access => {
                        self.permissions(ui, &target, report, row)
                    }
                    _ => self.maintenance(ui, &target, report, row),
                };
            } else if self.queue.is_empty() {
                ui.weak(Self::hint(report, c.profile.engine));
            }
            if !target.read_only
                && !self.queue.is_empty()
                && matches!(report, Report::Roles | Report::Grants | Report::Access)
            {
                script = script.or_else(|| self.batch(ui, report, set, grid.has_report_filter()));
            }
            script
        })
        .inner
    }
}

fn header(ui: &mut Ui, report: Report, row: &Row, target: &Target<'_>) {
    let key = cell(row, 0);
    let other = cell(row, 1);
    let (icon, title) = match report {
        Report::Settings => (Icon::SlidersHorizontal, key.to_owned()),
        Report::Roles => (Icon::KeyRound, key.to_owned()),
        Report::Grants => (Icon::KeyRound, format!("{key} → {other}")),
        Report::Structure | Report::Constraints => (
            Icon::Columns,
            format!("{}.{} · {other}", target.context.schema, key),
        ),
        Report::Partitions if !target.pg() => {
            (Icon::Layers, format!("{key}.{other} · {}", cell(row, 2)))
        }
        Report::Indexes => (
            Icon::ListOrdered,
            format!("{key}.{other} · {}", cell(row, 2)),
        ),
        Report::Access => (Icon::Shield, format!("{key}.{other}")),
        _ => (Icon::Table, format!("{key}.{other}")),
    };
    ui.horizontal(|ui| {
        let p = ui::palette(ui);
        ui.label(theme::icon(icon, 16., p.accent));
        if target.read_only {
            ui.label(theme::icon(Icon::Lock, 14., p.muted))
                .on_hover_text("Perfil de consulta");
        }
        ui.add(egui::Label::new(egui::RichText::new(&title).font(theme::bold(14.))).truncate())
            .on_hover_text(&title);
    });
}

fn combo(
    ui: &mut Ui,
    id: &str,
    value: &mut usize,
    items: &[&str],
    enabled: impl Fn(usize) -> bool,
) {
    *value = (*value).min(items.len() - 1);
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width().clamp(95., 208.))
        .selected_text(items[*value])
        .show_ui(ui, |ui| {
            for (i, name) in items.iter().enumerate() {
                ui.add_enabled_ui(enabled(i), |ui| ui.selectable_value(value, i, *name));
            }
        });
}

fn field(ui: &mut Ui, label: &str, input: &mut String, hint: &str) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [86., ui::ACTION_HEIGHT],
            egui::Label::new(label).halign(egui::Align::Min),
        );
        ui.add(
            egui::TextEdit::singleline(input)
                .hint_text(hint)
                .desired_width(ui.available_width()),
        );
    });
}

fn open_sql(ui: &mut Ui, enabled: bool) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        action(ui, Icon::FileCode, "Abrir SQL", Kind::Primary)
    })
    .inner
    .on_hover_text("Abrir em nova aba para revisar antes de executar")
}
fn scope_allowed(target: &Target<'_>, row: &Row, scope: usize) -> bool {
    if target.read_only || scope > 3 {
        return false;
    }
    if target.context.engine == Engine::MySql {
        return scope != 0 || row.get(2).is_some_and(Option::is_some);
    }
    if target.context.engine == Engine::SqlServer {
        return scope == 0;
    }
    if target.pg() {
        if scope == 2 && (row.len() < 15 || cell(row, 14) == "Sem acesso")
            || scope == 1 && !valid_name(&target.context.database)
        {
            return false;
        }
        match cell(row, 3) {
            "user" | "superuser" => true,
            "backend" | "superuser-backend" => scope != 0,
            "postmaster" | "sighup" => scope == 2,
            _ => false,
        }
    } else {
        match scope {
            0 => cell(row, 2) == "TRUE",
            2 => matches!(cell(row, 3), "IMMEDIATE" | "DEFERRED" | "FALSE"),
            _ => matches!(cell(row, 3), "IMMEDIATE" | "DEFERRED"),
        }
    }
}

fn setting_query(target: &Target<'_>, row: &Row) -> String {
    if target.context.engine == Engine::SqlServer {
        return format!(
            "SELECT name,CONVERT(nvarchar(256),[value]) AS configurado,CONVERT(nvarchar(256),value_in_use) AS ativo,is_dynamic,is_advanced,description FROM sys.configurations WHERE name={};",
            database::mssql_sql::literal(cell(row, 0))
        );
    }
    if target.context.engine == Engine::MySql {
        let name = database::mysql_sql::literal(cell(row, 0));
        return format!(
            "SELECT VARIABLE_NAME, VARIABLE_VALUE FROM performance_schema.session_variables WHERE VARIABLE_NAME={name};"
        );
    }
    let name = literal(cell(row, 0), target.pg());
    if target.pg() {
        format!(
            "SELECT session_user, current_user, name, setting, unit, source, reset_val, pending_restart\nFROM pg_catalog.pg_settings\nWHERE name = {name};"
        )
    } else {
        format!(
            "SELECT name, display_value, ismodified, isses_modifiable, issys_modifiable\nFROM SYS.V_$PARAMETER\nWHERE name = {name};"
        )
    }
}

impl Actions {
    fn setting_sql(&self, target: &Target<'_>, row: &Row, reset: bool) -> Option<String> {
        let raw = self.entry.trim();
        if !target.accepts(Report::Settings, row)
            || !scope_allowed(target, row, self.scope)
            || (!reset && (raw.is_empty() || self.entry.contains(['\n', '\r', '\0'])))
        {
            return None;
        }
        let key = cell(row, 0);
        if target.context.engine == Engine::MySql {
            return mysql::setting_sql(key, self.scope, raw, reset);
        }
        if target.context.engine == Engine::SqlServer {
            return if reset {
                None
            } else {
                mssql::setting(row, raw)
            };
        }
        if target.pg() {
            let command = if reset { "RESET" } else { "SET" };
            let prefix = match self.scope {
                0 => String::new(),
                1 => format!("ALTER DATABASE {} ", ident(&target.context.database)),
                2 => "ALTER SYSTEM ".into(),
                3 if target.role_valid(&self.role) => {
                    format!("ALTER ROLE {} ", ident(&self.role))
                }
                _ => return None,
            };
            let value = if reset {
                String::new()
            } else {
                format!(" = {}", literal(raw, true))
            };
            Some(format!("{prefix}{command} {}{value};", ident(key)))
        } else if !reset && raw.len() <= 2000 {
            let prefix = if self.scope == 0 { "SESSION" } else { "SYSTEM" };
            let scope = ["", " SCOPE=MEMORY", " SCOPE=SPFILE", " SCOPE=BOTH"][self.scope];
            let deferred = if matches!(self.scope, 1 | 3) && cell(row, 3) == "DEFERRED" {
                " DEFERRED"
            } else {
                ""
            };
            Some(format!(
                "ALTER {prefix} SET {} = {}{deferred}{scope};",
                ident(key),
                literal(raw, false)
            ))
        } else {
            None
        }
    }

    fn settings(&mut self, ui: &mut Ui, target: &Target<'_>, row: &Row) -> Option<String> {
        let mut script = None;
        let current = cell(
            row,
            if target.context.engine == Engine::SqlServer {
                2
            } else {
                1
            },
        );
        let value = if current.is_empty() { "—" } else { current };
        let unit = if target.pg() { cell(row, 2) } else { "" };
        ui.horizontal(|ui| {
            ui.weak("Valor coletado");
            ui.add(
                egui::Label::new(egui::RichText::new(format!("{value} {unit}")).monospace())
                    .truncate(),
            )
            .on_hover_text(if target.context.engine == Engine::SqlServer {
                cell(row, 8)
            } else if target.pg() {
                cell(row, 12)
            } else {
                cell(row, 6)
            });
        });
        let allowed = (0..4).any(|i| scope_allowed(target, row, i));
        if allowed {
            let scopes = if target.context.engine == Engine::SqlServer {
                ["Instância", "", "", ""]
            } else if target.pg() {
                ["Sessão", "Banco", "Instância", "Papel"]
            } else if target.context.engine == Engine::MySql {
                ["Sessão", "Global", "Persistir", "Só persistir"]
            } else {
                ["Sessão", "Memória", "SPFILE", "Memória + SPFILE"]
            };
            if target.context.engine == Engine::SqlServer {
                ui.weak(format!("Configurado na instância · {}", cell(row, 3)));
            } else {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [86., ui::ACTION_HEIGHT],
                        egui::Label::new("Escopo").halign(egui::Align::Min),
                    );
                    combo(ui, "scope", &mut self.scope, &scopes, |i| {
                        scope_allowed(target, row, i)
                    });
                });
            }
            if target.pg() && self.scope == 3 {
                field(ui, "Papel", &mut self.role, "Nome exato");
            }
            field(ui, "Novo valor", &mut self.entry, "Informe o valor");
            let help = if target.context.engine == Engine::SqlServer {
                "Use AutoCommit sem transação aberta. RECONFIGURE afeta a instância inteira. Opções não dinâmicas exigem reinício."
            } else if target.context.engine == Engine::MySql {
                match self.scope {
                    0 => {
                        "Afeta a sessão do editor. O servidor valida o escopo e o tipo da variável."
                    }
                    1 => "SET GLOBAL altera o valor em memória até o próximo reinício.",
                    2 => {
                        "SET PERSIST altera o valor global e o arquivo mysqld-auto.cnf. RESET remove apenas o valor persistido."
                    }
                    _ => "SET PERSIST_ONLY altera mysqld-auto.cnf para o próximo reinício.",
                }
            } else {
                match (target.pg(), self.scope, cell(row, 3)) {
                    (true, 2, "postmaster") => "Exige autocommit e reinício do servidor.",
                    (true, 2, _) => {
                        "Exige autocommit. Recarregue a configuração após conferir o arquivo."
                    }
                    (true, 1 | 3, _) => "Vale para novas conexões do destino escolhido.",
                    (false, 2, _) => "Grava no SPFILE. O valor entra em vigor após reiniciar.",
                    (false, 1 | 3, "DEFERRED") => "A alteração afeta as próximas sessões.",
                    (false, 1, _) => "Alteração em memória, até o próximo reinício.",
                    _ => "",
                }
            };
            if !help.is_empty() {
                ui.small(help);
            }
        } else if !target.read_only {
            ui.weak("Nenhum escopo editável nesta coleta.");
        }
        ui.horizontal_wrapped(|ui| {
            if allowed {
                let change = self.setting_sql(target, row, false);
                if open_sql(ui, change.is_some())
                    .on_disabled_hover_text("Confira o valor, o papel e o escopo.")
                    .clicked()
                {
                    script = change;
                }
            }
            if action(ui, Icon::Search, "Conferir", Kind::Plain)
                .on_hover_text("Consultar o valor na sessão do editor")
                .clicked()
            {
                script = Some(setting_query(target, row));
            }
            if matches!(target.context.engine, Engine::MySql | Engine::PostgreSql) && allowed {
                let reset = self.setting_sql(target, row, true);
                if ui
                    .add_enabled_ui(reset.is_some(), |ui| {
                        action(ui, Icon::RotateCcw, "RESET", Kind::Plain)
                    })
                    .inner
                    .on_hover_text("Preparar a remoção da configuração neste escopo")
                    .clicked()
                {
                    script = reset;
                }
            }
        });
        script
    }
}

fn rights(row: &Row, pg: bool) -> &'static [&'static str] {
    if pg {
        return &["SELECT", "INSERT", "UPDATE", "DELETE", "REFERENCES"];
    }
    match cell(row, 3) {
        "EXECUTE" => &["EXECUTE"],
        "READ" => &["READ"],
        "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "REFERENCES" => {
            &["SELECT", "INSERT", "UPDATE", "DELETE", "REFERENCES"]
        }
        _ => &[],
    }
}

fn direct(row: &Row, pg: bool) -> bool {
    let (member, role) = (cell(row, 0), cell(row, 1));
    let delimiter = if pg { " → " } else { " / " };
    !member.contains(delimiter)
        && !role.contains(delimiter)
        && if pg {
            cell(row, 3) == format!("{member}{delimiter}{role}")
        } else {
            cell(row, 4) == format!("{delimiter}{role}")
        }
}

fn access_query(target: &Target<'_>, row: &Row, report: Report, memberships: bool) -> String {
    if target.context.engine == Engine::SqlServer {
        return mssql::access_query(target, row, report, memberships);
    }
    if target.context.engine == Engine::MySql {
        return mysql::access_query(row, report, memberships);
    }
    let pg = target.pg();
    let key = literal(cell(row, 0), pg);
    let object = literal(cell(row, 1), pg);
    if report == Report::Access {
        return if pg {
            format!(
                "SELECT pg_catalog.pg_get_userbyid(a.grantor) AS grantor,\n       CASE WHEN a.grantee=0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(a.grantee) END AS grantee,\n       a.privilege_type, a.is_grantable, c.relrowsecurity\nFROM pg_catalog.pg_class c\nJOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace\nCROSS JOIN LATERAL pg_catalog.aclexplode(coalesce(c.relacl,pg_catalog.acldefault('r',c.relowner))) a\nWHERE n.nspname={key} AND c.relname={object}\nORDER BY 2,3;"
            )
        } else {
            format!(
                "SELECT grantor, grantee, privilege, grantable\nFROM SYS.ALL_TAB_PRIVS\nWHERE table_schema={key} AND table_name={object}\nORDER BY grantee, privilege;"
            )
        };
    }
    if memberships {
        return if pg {
            format!(
                "SELECT r.rolname AS papel, m.admin_option, pg_catalog.pg_get_userbyid(m.grantor) AS grantor\nFROM pg_catalog.pg_auth_members m\nJOIN pg_catalog.pg_roles r ON r.oid=m.roleid\nJOIN pg_catalog.pg_roles u ON u.oid=m.member\nWHERE u.rolname={key}\nORDER BY r.rolname;"
            )
        } else {
            format!(
                "SELECT grantee, granted_role, admin_option, default_role\nFROM SYS.DBA_ROLE_PRIVS\nWHERE grantee={key}\nORDER BY granted_role;"
            )
        };
    }
    let schema = literal(&target.context.schema, pg);
    if pg {
        format!(
            "SELECT n.nspname, c.relname, p.privilege,\n       pg_catalog.has_table_privilege({key},c.oid,p.privilege) AS permitido, c.relrowsecurity\nFROM pg_catalog.pg_class c\nJOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace\nCROSS JOIN (VALUES ('SELECT'),('INSERT'),('UPDATE'),('DELETE')) p(privilege)\nWHERE n.nspname={schema} AND c.relkind IN ('r','p','v','f','m')\nORDER BY 1,2,3;"
        )
    } else {
        format!(
            "SELECT grantee, owner, table_name, privilege\nFROM SYS.DBA_TAB_PRIVS\nWHERE owner={schema} AND (grantee IN ({key},'PUBLIC') OR grantee IN (\n    SELECT granted_role FROM SYS.DBA_ROLE_PRIVS\n    START WITH grantee={key} CONNECT BY NOCYCLE PRIOR granted_role=grantee\n))\nORDER BY 2,3,4;"
        )
    }
}

impl Actions {
    fn permission_sql(&self, target: &Target<'_>, report: Report, row: &Row) -> Option<String> {
        if target.read_only || !target.accepts(report, row) {
            return None;
        }
        if target.context.engine == Engine::MySql {
            return mysql::permission_sql(self, report, row);
        }
        if target.context.engine == Engine::SqlServer {
            return mssql::permission_sql(self, target, report, row);
        }
        let role = self.role.as_str();
        let key = cell(row, 0);
        let other = cell(row, 1);
        match report {
            Report::Roles if target.role_valid(key) && target.role_valid(role) && role != key => {
                Some(grant(&ident(role), key, self.revoke))
            }
            Report::Grants
                if target.role_valid(key)
                    && target.role_valid(other)
                    && other != key
                    && direct(row, target.pg()) =>
            {
                Some(grant(&ident(other), key, true))
            }
            Report::Access if target.role_valid(role) => {
                let privilege = rights(row, target.pg()).get(self.privilege)?;
                Some(grant(
                    &format!("{privilege} ON {}", qualified(key, other)),
                    role,
                    self.revoke,
                ))
            }
            _ => None,
        }
    }

    fn permissions(
        &mut self,
        ui: &mut Ui,
        target: &Target<'_>,
        report: Report,
        row: &Row,
    ) -> Option<String> {
        let mut script = None;
        let mysql = target.context.engine == Engine::MySql;
        let mssql = target.context.engine == Engine::SqlServer;
        let editable = !target.read_only
            && (mysql
                || (mssql && mssql::editable(target, report, row))
                || !mssql
                    && match report {
                        Report::Grants => {
                            direct(row, target.pg())
                                && target.role_valid(cell(row, 0))
                                && target.role_valid(cell(row, 1))
                        }
                        Report::Access => !rights(row, target.pg()).is_empty(),
                        _ => target.role_valid(cell(row, 0)),
                    });
        if editable && report != Report::Grants {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.revoke, false, "Conceder");
                ui.selectable_value(&mut self.revoke, true, "Revogar");
                if report == Report::Access {
                    combo(
                        ui,
                        "privilege",
                        &mut self.privilege,
                        if mysql {
                            mysql::RIGHTS
                        } else if mssql {
                            mssql::rights(row)
                        } else {
                            rights(row, target.pg())
                        },
                        |_| true,
                    );
                }
            });
            field(
                ui,
                if report == Report::Roles {
                    "Papel"
                } else {
                    "Destinatário"
                },
                &mut self.role,
                if report == Report::Roles {
                    "Nome exato do papel"
                } else {
                    "Papel ou usuário"
                },
            );
            if mysql {
                field(ui, "Host", &mut self.host, "Host exato da conta ou papel");
            }
        } else if !target.read_only && mssql && report == Report::Access && !editable {
            ui.weak("A revisão automática atende concessões simples em objetos. Confira a coluna, o efeito e o privilégio da regra selecionada.");
        } else if !target.read_only && report == Report::Grants && !editable {
            ui.weak("Vínculo indireto ou protegido. Confira a associação direta.");
        }
        ui.horizontal_wrapped(|ui| {
            if editable {
                let statement = self.permission_sql(target, report, row);
                let enabled = statement.is_some();
                let revoke = report == Report::Grants;
                let label = if revoke && mssql {
                    "Revisar DROP MEMBER"
                } else if revoke {
                    "Revisar REVOKE"
                } else {
                    "Abrir SQL"
                };
                if ui
                    .add_enabled_ui(enabled, |ui| {
                        action(ui, Icon::FileCode, label, Kind::Primary)
                    })
                    .inner
                    .on_hover_text("Abrir a instrução para revisão no editor")
                    .on_disabled_hover_text(
                        "Informe o nome exato, sem aspas. Não são aceitos PUBLIC e autoassociação.",
                    )
                    .clicked()
                {
                    script = statement.clone();
                }
                let duplicate = statement
                    .as_ref()
                    .is_some_and(|sql| self.queue.iter().any(|item| item.sql == *sql));
                if ui
                    .add_enabled_ui(enabled && !duplicate, |ui| {
                        action(
                            ui,
                            Icon::Plus,
                            if duplicate { "No lote" } else { "Adicionar" },
                            Kind::Plain,
                        )
                    })
                    .inner
                    .on_hover_text("Adicionar e selecionar outra linha para continuar o lote")
                    .clicked()
                    && let Some(sql) = statement
                {
                    self.queue.push(BatchItem {
                        report,
                        source: row.clone(),
                        sql,
                    });
                }
            }
            if action(
                ui,
                Icon::Search,
                if report == Report::Access {
                    "Conferir"
                } else {
                    "Privilégios"
                },
                Kind::Plain,
            )
            .on_hover_text("Ver a consulta de privilégios deste schema")
            .clicked()
            {
                script = Some(access_query(target, row, report, false));
            }
            if report != Report::Access
                && action(ui, Icon::Network, "Associações", Kind::Plain)
                    .on_hover_text("Ver papéis concedidos diretamente")
                    .clicked()
            {
                script = Some(access_query(target, row, report, true));
            }
        });
        script
    }

    fn batch_matches(&self, report: Report, present: &std::collections::HashSet<&Row>) -> bool {
        !self.queue.is_empty()
            && self
                .queue
                .iter()
                .all(|item| item.report == report && present.contains(&item.source))
    }

    fn review_batch(
        &self,
        report: Report,
        present: &std::collections::HashSet<&Row>,
    ) -> Option<String> {
        self.batch_matches(report, present).then(|| {
            self.queue
                .iter()
                .map(|item| item.sql.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    fn batch_note(&self, filtered: bool) -> String {
        let mut note = String::new();
        if let Some((report, row)) = &self.selected {
            let others = self
                .queue
                .iter()
                .filter(|item| item.report != *report || item.source != *row)
                .count();
            note = match others {
                0 => String::new(),
                1 => "1 instrução de outra linha.".into(),
                n => format!("{n} instruções de outras linhas."),
            };
        }
        if filtered {
            if !note.is_empty() {
                note.push(' ');
            }
            note.push_str("A revisão inclui linhas ocultas pelo filtro.");
        }
        note
    }

    fn batch(
        &mut self,
        ui: &mut Ui,
        report: Report,
        set: &ResultSet,
        filtered: bool,
    ) -> Option<String> {
        let mut script = None;
        ui.separator();
        let present = set.rows.iter().collect::<std::collections::HashSet<_>>();
        let ready = self.batch_matches(report, &present);
        ui.horizontal_wrapped(|ui| {
            let caption = format!("Revisar lote ({})", self.pending());
            if ui
                .add_enabled_ui(ready, |ui| {
                    action(ui, Icon::ListChecks, &caption, Kind::Selected)
                })
                .inner
                .on_hover_text("Abrir o lote em uma aba SQL, sem executar")
                .clicked()
            {
                script = self.review_batch(report, &present);
            }
            if ui::tool(ui, Icon::Undo, "Retirar a última instrução do lote") {
                self.queue.pop();
            }
            if ui::tool(ui, Icon::Trash, "Limpar o lote local") {
                self.queue.clear();
            }
        });
        if self.queue.is_empty() {
            return script;
        }
        if ready {
            let note = self.batch_note(filtered);
            if !note.is_empty() {
                ui.small(note);
            }
        } else {
            ui.colored_label(
                ui::palette(ui).warning,
                "A coleta mudou. Remova as instruções desatualizadas para revisar o lote.",
            );
            if ui.button("Remover desatualizadas").clicked() {
                self.queue
                    .retain(|item| item.report == report && present.contains(&item.source));
            }
        }
        script
    }
}

struct Task {
    name: &'static str,
    detail: &'static str,
    sql: String,
}

const ORACLE_STATS_DETAIL: &str =
    "Exige sessão sem transação aberta. Confira a carga e o impacto nos planos de execução.";

fn oracle_statistics(call: &str) -> String {
    // DBMS_STATS can commit earlier work. Check for pending changes in the
    // same block so the protection travels with the generated SQL.
    format!(
        "BEGIN\n    IF SYS.DBMS_TRANSACTION.LOCAL_TRANSACTION_ID(FALSE) IS NOT NULL THEN\n        SYS.DBMS_STANDARD.RAISE_APPLICATION_ERROR(-20081, 'Há uma transação aberta. Execute COMMIT ou ROLLBACK antes de atualizar estatísticas.');\n    END IF;\n    SYS.DBMS_STATS.{call};\nEND;\n/"
    )
}

fn tasks(target: &Target<'_>, report: Report, row: &Row) -> Vec<Task> {
    let mut items = Vec::new();
    if !target.accepts(report, row) {
        return items;
    }
    if target.context.engine == Engine::MySql {
        return mysql::tasks(target, report, row);
    }
    if target.context.engine == Engine::SqlServer {
        return mssql::tasks(target, report, row);
    }
    let pg = target.pg();
    let writable = !target.read_only;
    let (schema, object) = if matches!(report, Report::Constraints | Report::Structure) {
        (target.context.schema.as_str(), cell(row, 0))
    } else {
        (cell(row, 0), cell(row, 1))
    };
    let table = qualified(schema, object);
    let owner = literal(schema, pg);
    let name = literal(object, pg);
    let dbms_owner = literal(&ident(schema), false);
    let dbms_name = literal(&ident(object), false);
    let add = |items: &mut Vec<Task>, name, detail, sql| items.push(Task { name, detail, sql });
    let count = "Pode percorrer todos os registros.";
    let stats = "Confira a carga e o impacto nos planos de execução.";
    let outside = "Exige autocommit e sessão sem transação aberta.";
    match report {
        Report::Tables => {
            if writable && pg {
                add(
                    &mut items,
                    "Atualizar estatísticas",
                    stats,
                    format!("ANALYZE VERBOSE {table};"),
                );
                add(
                    &mut items,
                    "VACUUM + ANALYZE",
                    outside,
                    format!("VACUUM (VERBOSE, ANALYZE) {table};"),
                );
            } else if writable {
                add(
                    &mut items,
                    "Atualizar estatísticas",
                    ORACLE_STATS_DETAIL,
                    oracle_statistics(&format!(
                        "GATHER_TABLE_STATS(\n        ownname => {dbms_owner}, tabname => {dbms_name}, cascade => TRUE)"
                    )),
                );
            }
            let query = if pg {
                format!(
                    "SELECT relname, n_live_tup, n_dead_tup, n_mod_since_analyze,\n       last_analyze, last_autoanalyze, last_vacuum, last_autovacuum,\n       pg_catalog.pg_table_size(relid) AS table_bytes,\n       pg_catalog.pg_indexes_size(relid) AS indexes_bytes\nFROM pg_catalog.pg_stat_user_tables\nWHERE schemaname={owner} AND relname={name};"
                )
            } else {
                format!(
                    "SELECT object_type, partition_name, num_rows, sample_size, last_analyzed,\n       stale_stats, stattype_locked\nFROM SYS.ALL_TAB_STATISTICS\nWHERE owner={owner} AND table_name={name}\nORDER BY partition_name;"
                )
            };
            add(&mut items, "Ver estatísticas", "", query);
            add(
                &mut items,
                "Contar linhas",
                count,
                format!("SELECT COUNT(*) AS total FROM {table};"),
            );
        }
        Report::Structure => {
            let column = literal(cell(row, 1), pg);
            let query = if pg {
                format!(
                    "SELECT attname, null_frac, avg_width, n_distinct, correlation\nFROM pg_catalog.pg_stats\nWHERE schemaname={owner} AND tablename={name} AND attname={column};"
                )
            } else {
                format!(
                    "SELECT column_name, num_distinct, num_nulls, histogram, num_buckets, sample_size, last_analyzed\nFROM SYS.ALL_TAB_COL_STATISTICS\nWHERE owner={owner} AND table_name={name} AND column_name={column};"
                )
            };
            add(&mut items, "Estatísticas da coluna", "", query);
            if writable && pg {
                add(
                    &mut items,
                    "Analisar coluna",
                    stats,
                    format!("ANALYZE VERBOSE {table} ({});", ident(cell(row, 1))),
                );
            }
        }
        Report::Indexes => {
            let query = if pg {
                format!(
                    "SELECT s.schemaname, s.indexrelname, s.relname, s.idx_scan, i.indisready, i.indisvalid,\n       pg_catalog.pg_get_indexdef(i.indexrelid) AS definition, d.stats_reset\nFROM pg_catalog.pg_stat_user_indexes s\nJOIN pg_catalog.pg_index i ON i.indexrelid=s.indexrelid\nJOIN pg_catalog.pg_stat_database d ON d.datname=current_database()\nWHERE s.schemaname={owner} AND s.indexrelname={name};"
                )
            } else {
                format!(
                    "SELECT i.status, i.index_type, i.partitioned, i.table_owner, i.table_name,\n       c.column_position, c.column_name, c.descend, i.last_analyzed\nFROM SYS.ALL_INDEXES i\nLEFT JOIN SYS.ALL_IND_COLUMNS c ON c.index_owner=i.owner AND c.index_name=i.index_name\nWHERE i.owner={owner} AND i.index_name={name}\nORDER BY c.column_position;"
                )
            };
            add(
                &mut items,
                "Inspecionar índice",
                "Poucas leituras não comprovam redundância.",
                query,
            );
            if writable
                && pg
                && target.version >= 120000
                && matches!(cell(row, 10), "t" | "true" | "TRUE")
            {
                add(
                    &mut items,
                    "REINDEX concorrente",
                    outside,
                    format!("REINDEX INDEX CONCURRENTLY {table};"),
                );
            }
            if !pg && cell(row, 10) == "YES" {
                add(
                    &mut items,
                    "Ver partições",
                    "A reconstrução de um índice particionado exige escolher a partição.",
                    format!(
                        "SELECT partition_name, status, tablespace_name, last_analyzed\nFROM SYS.ALL_IND_PARTITIONS\nWHERE index_owner={owner} AND index_name={name}\nORDER BY partition_position;"
                    ),
                );
            }
            if writable
                && !pg
                && cell(row, 10) == "NO"
                && matches!(
                    cell(row, 5),
                    "NORMAL"
                        | "NORMAL/REV"
                        | "FUNCTION-BASED NORMAL"
                        | "BITMAP"
                        | "FUNCTION-BASED BITMAP"
                )
            {
                add(
                    &mut items,
                    "Atualizar estatísticas",
                    ORACLE_STATS_DETAIL,
                    oracle_statistics(&format!(
                        "GATHER_INDEX_STATS(ownname => {dbms_owner}, indname => {dbms_name})"
                    )),
                );
                add(
                    &mut items,
                    "Reconstruir índice",
                    "Pode bloquear gravações e confirmar a transação atual.",
                    format!("ALTER INDEX {table} REBUILD;"),
                );
            }
        }
        Report::Partitions if pg => {
            // pg_inherits includes index partitions. Never assume this row can
            // be scanned, vacuumed or analyzed as an ordinary table.
            add(
                &mut items,
                "Examinar partição",
                "",
                format!(
                    "SELECT c.relkind, n.nspname, c.relname, pn.nspname AS parent_schema, p.relname AS parent_name,\n       pg_catalog.pg_get_expr(c.relpartbound,c.oid) AS bounds,\n       pg_catalog.pg_total_relation_size(c.oid) AS bytes\nFROM pg_catalog.pg_inherits i\nJOIN pg_catalog.pg_class c ON c.oid=i.inhrelid\nJOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace\nJOIN pg_catalog.pg_class p ON p.oid=i.inhparent\nJOIN pg_catalog.pg_namespace pn ON pn.oid=p.relnamespace\nWHERE c.relispartition AND n.nspname={owner} AND c.relname={name};"
                ),
            );
            if writable {
                add(
                    &mut items,
                    "Preparar ANALYZE",
                    "A consulta só propõe SQL para partições de tabela.",
                    format!(
                        "SELECT pg_catalog.format('ANALYZE VERBOSE %I.%I;',n.nspname,c.relname) AS sql_sugerido\nFROM pg_catalog.pg_class c\nJOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace\nWHERE c.relispartition AND c.relkind IN ('r','p')\n  AND n.nspname={owner} AND c.relname={name};"
                    ),
                );
            }
        }
        Report::Partitions => {
            let partition = ident(cell(row, 2));
            add(
                &mut items,
                "Contar na partição",
                count,
                format!("SELECT COUNT(*) AS total FROM {table} PARTITION ({partition});"),
            );
            if writable {
                let part = literal(&partition, false);
                add(
                    &mut items,
                    "Atualizar estatísticas",
                    ORACLE_STATS_DETAIL,
                    oracle_statistics(&format!(
                        "GATHER_TABLE_STATS(\n        ownname => {dbms_owner}, tabname => {dbms_name}, partname => {part},\n        granularity => 'PARTITION', cascade => TRUE)"
                    )),
                );
            }
        }
        Report::Constraints => {
            let constraint = literal(cell(row, 1), pg);
            let query = if pg {
                format!(
                    "SELECT k.conname, k.contype, k.convalidated, k.condeferrable,\n       pg_catalog.pg_get_constraintdef(k.oid) AS definition\nFROM pg_catalog.pg_constraint k\nJOIN pg_catalog.pg_class t ON t.oid=k.conrelid\nJOIN pg_catalog.pg_namespace n ON n.oid=t.relnamespace\nWHERE n.nspname={owner} AND t.relname={name} AND k.conname={constraint};"
                )
            } else {
                format!(
                    "SELECT k.constraint_type, k.status, k.validated, a.position, a.column_name,\n       p.owner AS parent_owner, p.table_name AS parent_table, b.column_name AS parent_column\nFROM SYS.ALL_CONSTRAINTS k\nLEFT JOIN SYS.ALL_CONS_COLUMNS a ON a.owner=k.owner AND a.constraint_name=k.constraint_name\nLEFT JOIN SYS.ALL_CONSTRAINTS p ON p.owner=k.r_owner AND p.constraint_name=k.r_constraint_name\nLEFT JOIN SYS.ALL_CONS_COLUMNS b ON b.owner=p.owner AND b.constraint_name=p.constraint_name AND b.position=a.position\nWHERE k.owner={owner} AND k.table_name={name} AND k.constraint_name={constraint}\nORDER BY a.position;"
                )
            };
            add(&mut items, "Ver definição", "", query);
            let eligible = if pg {
                matches!(cell(row, 2), "c" | "f") && matches!(cell(row, 3), "f" | "false" | "FALSE")
            } else {
                matches!(cell(row, 4), "C" | "R")
                    && cell(row, 5) == "ENABLED"
                    && cell(row, 6) == "NOT VALIDATED"
            };
            if writable && eligible {
                let action = if pg { "VALIDATE" } else { "ENABLE VALIDATE" };
                let key = ident(cell(row, 1));
                add(
                    &mut items,
                    "Validar constraint",
                    "Pode examinar a tabela inteira e adquirir bloqueios.",
                    format!("ALTER TABLE {table} {action} CONSTRAINT {key};"),
                );
            }
        }
        _ => {}
    }
    items
}

impl Actions {
    fn maintenance(
        &mut self,
        ui: &mut Ui,
        target: &Target<'_>,
        report: Report,
        row: &Row,
    ) -> Option<String> {
        let items = tasks(target, report, row);
        if items.is_empty() {
            return None;
        }
        let mut script = None;
        ui.horizontal_wrapped(|ui| {
            if items.len() == 1 {
                self.choice = 0;
                ui.label(items[0].name);
            } else {
                let labels = items.iter().map(|task| task.name).collect::<Vec<_>>();
                combo(ui, "maintenance-task", &mut self.choice, &labels, |_| true);
            }
            if open_sql(ui, true).clicked() {
                script = Some(items[self.choice].sql.clone());
            }
        });
        let detail = items[self.choice].detail;
        if !detail.is_empty() {
            ui.small(detail);
        }
        script
    }
}

fn grant(what: &str, to: &str, revoke: bool) -> String {
    let who = ident(to);
    if revoke {
        format!("REVOKE {what} FROM {who};")
    } else {
        format!("GRANT {what} TO {who};")
    }
}
#[test]
fn quoted_identifiers_and_values() {
    assert_eq!(
        grant("SELECT ON x", "A\" B", false),
        "GRANT SELECT ON x TO \"A\"\" B\";"
    );
    assert_eq!(literal("a\\'b", true), "E'a\\\\''b'");
}

#[cfg(test)]
pub(super) fn oracle_table_statistics(context: &SessionContext, name: &str) -> String {
    let target = Target {
        context,
        version: 0,
        read_only: false,
        role_bytes: 30,
    };
    tasks(
        &target,
        Report::Tables,
        &vec![Some(context.schema.clone()), Some(name.to_owned())],
    )
    .into_iter()
    .find(|task| task.name == "Atualizar estatísticas")
    .unwrap()
    .sql
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::WorkspaceContext;

    fn scope(engine: Engine) -> SessionContext {
        WorkspaceContext {
            engine,
            schema: "Lo'ja\"1".into(),
            database: "db\"live".into(),
            ..Default::default()
        }
        .into()
    }
    fn target(context: &SessionContext) -> Target<'_> {
        Target {
            context,
            version: 180000,
            read_only: false,
            role_bytes: if context.engine == Engine::Oracle {
                30
            } else {
                63
            },
        }
    }
    fn row(items: &[&str]) -> Row {
        items.iter().map(|s| Some((*s).into())).collect()
    }
    fn samples(t: &Target<'_>) -> Vec<(Report, Row)> {
        let owner = &t.context.schema;
        vec![
            (
                Report::Settings,
                if t.pg() {
                    row(&["work_mem", "4096", "kB", "user"])
                } else {
                    row(&["optimizer_mode", "ALL_ROWS", "TRUE", "IMMEDIATE"])
                },
            ),
            (Report::Roles, row(&["joana"])),
            (
                Report::Grants,
                if t.pg() {
                    row(&["joana", "analista", "t", "joana → analista"])
                } else {
                    row(&["joana", "analista", "NO", "YES", " / analista"])
                },
            ),
            (
                Report::Access,
                row(&[owner, "Pedido\"x", "joana", "UPDATE"]),
            ),
            (Report::Tables, row(&[owner, "Pedido\"x"])),
            (
                Report::Indexes,
                row(&[
                    owner,
                    "idx",
                    "t",
                    "VALID",
                    "NONUNIQUE",
                    "NORMAL",
                    "",
                    "",
                    "",
                    "",
                    if t.pg() { "t" } else { "NO" },
                ]),
            ),
            (Report::Structure, row(&["Pedido\"x", "item id"])),
            (Report::Partitions, row(&[owner, "Pedido\"x", "part'01"])),
            (
                Report::Constraints,
                if t.pg() {
                    row(&["Pedido\"x", "fk", "f", "f"])
                } else {
                    row(&["Pedido\"x", "fk", "1", "x", "R", "ENABLED", "NOT VALIDATED"])
                },
            ),
        ]
    }

    #[test]
    fn oracle_statistics_forms_check_before_calling_dbms_stats() {
        let context = scope(Engine::Oracle);
        let t = target(&context);
        for (report, source) in samples(&t)
            .into_iter()
            .filter(|(r, _)| matches!(r, Report::Tables | Report::Indexes | Report::Partitions))
        {
            let task = tasks(&t, report, &source)
                .into_iter()
                .find(|task| task.name == "Atualizar estatísticas")
                .unwrap();
            let guard = task
                .sql
                .find("SYS.DBMS_TRANSACTION.LOCAL_TRANSACTION_ID(FALSE)")
                .unwrap();
            assert!(guard < task.sql.find("SYS.DBMS_STATS.GATHER_").unwrap());
            assert_eq!(database::oracle_statements(&task.sql).len(), 1);
        }
    }

    #[test]
    fn every_protected_form_has_only_read_queries_and_quotes_the_correct_schema() {
        for engine in [Engine::PostgreSql, Engine::Oracle] {
            let context = scope(engine);
            let mut t = target(&context);
            t.read_only = true;
            let mut a = Actions::default();
            for (report, source) in samples(&t) {
                assert!(Actions::available(report, engine, true));
                assert!(!Actions::hint(report, engine).is_empty());
                a.select(report, &source, &t);
                a.entry = "abc".into();
                a.role = "joana".into();
                let scripts = match report {
                    Report::Settings => {
                        assert!(
                            a.setting_sql(&t, &source, false).is_none()
                                && a.setting_sql(&t, &source, true).is_none()
                        );
                        vec![setting_query(&t, &source)]
                    }
                    Report::Grants | Report::Access | Report::Roles => {
                        assert!(a.permission_sql(&t, report, &source).is_none());
                        vec![access_query(&t, &source, report, false)]
                    }
                    _ => tasks(&t, report, &source)
                        .into_iter()
                        .map(|task| task.sql)
                        .collect(),
                };
                assert!(!scripts.is_empty());
                for sql in scripts {
                    assert!(sql.starts_with("SELECT "), "{sql}");
                    if report != Report::Settings {
                        assert!(
                            sql.contains("Lo''ja\"1") || sql.contains("\"Lo'ja\"\"1\""),
                            "{sql}"
                        );
                    }
                }
            }
            assert!(!Actions::available(Report::Jobs, engine, false));
            assert!(tasks(&t, Report::Tables, &row(&["other", "Pedido"])).is_empty());
        }
    }

    #[test]
    fn role_changes_skip_inherited_memberships_and_keep_exact_names() {
        for engine in [Engine::PostgreSql, Engine::Oracle] {
            let context = scope(engine);
            let t = target(&context);
            let mut a = Actions::default();
            let member = row(&["Operador"]);
            a.role = "PUBLIC".into();
            assert!(a.permission_sql(&t, Report::Roles, &member).is_none());
            a.role = "Operador".into();
            assert!(a.permission_sql(&t, Report::Roles, &member).is_none());
            a.role = " Rel\"atorio ".into();
            assert_eq!(
                a.permission_sql(&t, Report::Roles, &member).unwrap(),
                "GRANT \" Rel\"\"atorio \" TO \"Operador\";"
            );
            a.role = "x".repeat(t.role_bytes + 1);
            assert!(a.permission_sql(&t, Report::Roles, &member).is_none());
            let direct = if t.pg() {
                row(&["a", "b", "t", "a → b"])
            } else {
                row(&["a", "b", "NO", "NO", " / b"])
            };
            assert_eq!(
                a.permission_sql(&t, Report::Grants, &direct).unwrap(),
                "REVOKE \"b\" FROM \"a\";"
            );
            let inherited = if t.pg() {
                row(&["a", "b", "t", "a → c → b"])
            } else {
                row(&["a", "b", "NO", "YES", " / c / b"])
            };
            assert!(a.permission_sql(&t, Report::Grants, &inherited).is_none());
        }
    }

    #[test]
    fn batches_follow_rows_not_positions_and_expire_with_the_session() {
        let context = scope(Engine::PostgreSql);
        let t = target(&context);
        let mut actions = Actions::default();
        actions.bind(&context);
        let rows = [
            row(&[&context.schema, "tb", "A", "SELECT"]),
            row(&[&context.schema, "tb", "B", "UPDATE"]),
        ];
        for source in &rows {
            actions.select(Report::Access, source, &t);
            let sql = actions.permission_sql(&t, Report::Access, source).unwrap();
            actions.queue.push(BatchItem {
                report: Report::Access,
                source: source.clone(),
                sql,
            });
        }
        assert_eq!(actions.batch_note(false), "1 instrução de outra linha.");
        assert_eq!(
            actions.batch_note(true),
            "1 instrução de outra linha. A revisão inclui linhas ocultas pelo filtro."
        );
        let other = row(&[&context.schema, "tb", "C", "UPDATE"]);
        actions.select(Report::Access, &other, &t);
        assert_eq!(actions.batch_note(false), "2 instruções de outras linhas.");
        actions.clear_selection();
        assert!(actions.role.is_empty() && actions.selected.is_none());
        assert_eq!(
            actions.batch_note(true),
            "A revisão inclui linhas ocultas pelo filtro."
        );
        assert_eq!(actions.pending(), 2);
        let current = rows.iter().rev().collect();
        let sql = actions.review_batch(Report::Access, &current).unwrap();
        assert_eq!(
            sql,
            "GRANT SELECT ON \"Lo'ja\"\"1\".\"tb\" TO \"A\";\nGRANT UPDATE ON \"Lo'ja\"\"1\".\"tb\" TO \"B\";"
        );
        assert!(actions.review_batch(Report::Roles, &current).is_none());
        let refreshed = rows[..1].iter().collect();
        assert!(actions.review_batch(Report::Access, &refreshed).is_none());
        actions.bind(&scope(Engine::PostgreSql));
        assert_eq!(actions.pending(), 0);
    }

    #[test]
    fn settings_respect_scope_and_do_not_generate_reset_without_visibility() {
        let context = scope(Engine::PostgreSql);
        let t = target(&context);
        let mut a = Actions {
            scope: 1,
            entry: "4'MB".into(),
            ..Default::default()
        };
        let mut param = row(&["work_mem", "4096", "kB", "user"]);
        assert_eq!(
            a.setting_sql(&t, &param, false).unwrap(),
            "ALTER DATABASE \"db\"\"live\" SET \"work_mem\" = '4''MB';"
        );
        a.scope = 2;
        param.resize(15, None);
        param[14] = Some("Sem acesso".into());
        assert!(a.setting_sql(&t, &param, true).is_none());
        a.scope = 3;
        assert!(a.setting_sql(&t, &param, false).is_none());
        a.role = "p\"p".into();
        assert_eq!(
            a.setting_sql(&t, &param, true).unwrap(),
            "ALTER ROLE \"p\"\"p\" RESET \"work_mem\";"
        );
        let context = scope(Engine::Oracle);
        let t = target(&context);
        let param = row(&["p", "10", "FALSE", "DEFERRED"]);
        a.scope = 0;
        assert!(a.setting_sql(&t, &param, false).is_none());
        a.scope = 1;
        assert!(
            a.setting_sql(&t, &param, false)
                .unwrap()
                .ends_with(" DEFERRED SCOPE=MEMORY;")
        );
        assert!(a.setting_sql(&t, &param, true).is_none());
    }

    #[test]
    fn validation_and_index_maintenance_require_compatible_metadata() {
        for engine in [Engine::PostgreSql, Engine::Oracle] {
            let context = scope(engine);
            let mut t = target(&context);
            let mut index = samples(&t)
                .into_iter()
                .find(|v| v.0 == Report::Indexes)
                .unwrap()
                .1;
            let list = tasks(&t, Report::Indexes, &index);
            assert!(list.iter().any(|item| item.sql.starts_with(if t.pg() {
                "REINDEX INDEX CONCURRENTLY"
            } else {
                "ALTER INDEX"
            })));
            if t.pg() {
                t.version = 110000;
            } else {
                index[10] = Some("YES".into());
            }
            assert!(
                tasks(&t, Report::Indexes, &index)
                    .iter()
                    .all(|item| item.sql.starts_with("SELECT "))
            );
            let mut constraint = samples(&t)
                .into_iter()
                .find(|v| v.0 == Report::Constraints)
                .unwrap()
                .1;
            let commands = tasks(&t, Report::Constraints, &constraint);
            assert_eq!(commands.len(), 2);
            assert!(
                commands[1]
                    .sql
                    .starts_with("ALTER TABLE \"Lo'ja\"\"1\".\"Pedido\"\"x\"")
            );
            if t.pg() {
                constraint[3] = Some("t".into());
            } else {
                constraint[5] = Some("DISABLED".into());
            }
            assert_eq!(tasks(&t, Report::Constraints, &constraint).len(), 1);
        }
    }

    fn test_app(ctx: &egui::Context) -> crate::model::App {
        use crate::model::{App, Session};
        let mut app = App::new(
            ctx,
            Ok(settings::Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting = Some(Session::with_catalog(Default::default()));
        app.poll();
        app
    }

    #[test]
    fn masks_hide_draft_and_batch_while_filtered_rows_stay_in_review() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx);
        let c = &mut app.connections[0];
        let context = scope(Engine::PostgreSql);
        c.live.as_mut().unwrap().info.context = context.clone();
        let report = Report::Access;
        let mut grid = DataGrid::default();
        let mut actions = Actions::default();
        actions.bind(&context);
        let set = ResultSet {
            columns: ["schema", "table", "grantee", "privilege"]
                .map(String::from)
                .into(),
            rows: ["ana", "bia"]
                .map(|name| row(&[&context.schema, "tb", name, "SELECT"]))
                .into(),
            ..Default::default()
        };
        for source in &set.rows {
            let t = target(&context);
            actions.select(report, source, &t);
            actions.queue.push(BatchItem {
                report,
                source: source.clone(),
                sql: actions.permission_sql(&t, report, source).unwrap(),
            });
        }
        grid.set_report_filter(Some(2), "bia", true);
        ctx.run_ui(Default::default(), |ui| grid.report_filter(ui, &set))
            .drop_without_applying_deltas();
        assert_eq!(grid.visible_count(), 1);
        assert!(grid.select_report_row(1));
        let frame = |actions: &mut Actions, grid: &mut DataGrid, events| {
            let mut mask = egui::Pos2::ZERO;
            let output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    mask = ui
                        .scope(|ui| grid.mask_checkbox(ui, 2, "Ocultar"))
                        .response
                        .rect
                        .center();
                    let response = ui
                        .scope(|ui| {
                            ui.set_width(390.);
                            assert!(
                                actions
                                    .show(ui, c, report, &set, grid.selected_row(), grid)
                                    .is_none()
                            );
                        })
                        .response;
                    assert!(response.rect.width() <= 391.);
                },
            );
            let mut visible = String::new();
            for item in &output.shapes {
                if let egui::Shape::Text(t) = &item.shape {
                    visible.push_str(t.galley.text());
                }
            }
            output.drop_without_applying_deltas();
            (mask, visible)
        };
        let (pos, visible) = frame(&mut actions, &mut grid, vec![]);
        assert!(visible.contains("Revisar lote (2)"), "{visible}");
        assert!(visible.contains("linhas ocultas pelo filtro"), "{visible}");
        let before = actions.form_id;
        let events = || {
            let mut input = vec![egui::Event::PointerMoved(pos)];
            input.extend([true, false].map(|pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            }));
            input
        };
        let (_, masked) = frame(&mut actions, &mut grid, events());
        assert!(grid.is_masked(2));
        assert!(!masked.contains("bia") && !masked.contains("Revisar lote"));
        assert!(actions.role.is_empty() && actions.selected.is_none());
        assert_ne!(actions.form_id, before);
        assert_eq!(actions.pending(), 2);
        frame(&mut actions, &mut grid, events());
        assert!(!grid.is_masked(2));
        let sql = actions
            .review_batch(report, &set.rows.iter().collect())
            .unwrap();
        assert!(sql.contains("\"ana\"") && sql.contains("\"bia\""));
    }

    #[test]
    fn forms_fit_a_390_point_popup_and_do_not_execute_on_open() {
        let ctx = egui::Context::default();
        let mut app = test_app(&ctx);
        for engine in [Engine::PostgreSql, Engine::Oracle] {
            let context = scope(engine);
            app.connections[0].profile.engine = engine;
            app.connections[0].live.as_mut().unwrap().info.context = context.clone();
            for read_only in [false, true] {
                app.connections[0].profile.read_only = read_only;
                let mut actions = Actions::default();
                for (report, source) in samples(&target(&context)) {
                    let set = ResultSet {
                        rows: vec![source],
                        ..Default::default()
                    };
                    ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                Default::default(),
                                egui::vec2(800., 550.),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            let response = ui
                                .scope(|ui| {
                                    ui.set_width(390.);
                                    assert!(
                                        actions
                                            .show(
                                                ui,
                                                &app.connections[0],
                                                report,
                                                &set,
                                                Some(0),
                                                &DataGrid::default()
                                            )
                                            .is_none()
                                    );
                                })
                                .response;
                            assert!(
                                response.rect.width() <= 391.,
                                "{engine} {report:?}: {:?}",
                                response.rect
                            );
                        },
                    )
                    .drop_without_applying_deltas();
                    assert!(actions.selected.is_some());
                }
            }
        }
        assert!(app.tabs.is_empty() && app.history.is_empty());
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
    fn postgres_actions_follow_live_report_rows() {
        use crate::model::{Command, Event, Session};
        use std::{env, sync::mpsc, time::Duration};
        let var = |key| env::var(key).unwrap();
        assert_eq!(var("PGHOST"), "127.0.0.1");
        assert_eq!(var("PGSSLMODE"), "disable");
        let profile = database::Profile {
            host: var("PGHOST"),
            port: var("PGPORT").parse().unwrap(),
            database: var("PGDATABASE"),
            user: var("PGUSER"),
            tls: database::TlsMode::Disable,
            ..Default::default()
        };
        let (wake, events) = mpsc::channel();
        let session = Session::connect(profile, var("PGPASSWORD"), move || {
            let _ = wake.send(());
        });
        let event = || {
            events.recv_timeout(Duration::from_secs(20)).unwrap();
            session.try_recv().unwrap()
        };
        assert!(matches!(event(), Event::Connected(_)));
        let execute = |sql: &str| {
            session.send(Command::Execute(sql.into())).unwrap();
            match event() {
                Event::Finished(r) => r,
                e => panic!("{sql}: {e:?}"),
            }
        };
        execute(
            r#"BEGIN;
            CREATE SCHEMA dbear_forms;
            SET LOCAL search_path = dbear_forms;
            CREATE ROLE dbear_member;
            CREATE ROLE dbear_analyst;
            CREATE TABLE parent("item id" integer) PARTITION BY LIST("item id");
            CREATE TABLE "Pedido""x" PARTITION OF parent FOR VALUES IN (2);
            INSERT INTO parent VALUES (2);
            ALTER TABLE "Pedido""x" ADD CONSTRAINT "ck" CHECK ("item id" > 0) NOT VALID;
            CREATE INDEX idx ON "Pedido""x" ("item id");
            GRANT SELECT ON "Pedido""x" TO dbear_member;"#,
        );
        let context: SessionContext = WorkspaceContext {
            schema: "dbear_forms".to_owned(),
            engine: Engine::PostgreSql,
            ..Default::default()
        }
        .into();
        let t = target(&context);
        for (report, column, key) in [
            (Report::Settings, 0, "work_mem"),
            (Report::Roles, 0, "dbear_member"),
            (Report::Grants, 0, "dbear_member"),
            (Report::Access, 2, "dbear_member"),
            (Report::Tables, 1, "Pedido\"x"),
            (Report::Structure, 0, "Pedido\"x"),
            (Report::Indexes, 1, "idx"),
            (Report::Partitions, 1, "Pedido\"x"),
            (Report::Constraints, 1, "ck"),
        ] {
            let result = execute(restgo_postgres::admin::report(report).unwrap());
            let source = result.sets[0]
                .rows
                .iter()
                .find(|r| cell(r, column) == key)
                .unwrap_or_else(|| panic!("missing {report:?} row"));
            assert!(t.accepts(report, source));
            let mut actions = Actions::default();
            actions.select(report, source, &t);
            match report {
                Report::Settings => {
                    actions.entry = "8MB".into();
                    execute(&actions.setting_sql(&t, source, false).unwrap());
                    let current = execute(&setting_query(&t, source));
                    assert_eq!(cell(&current.sets[0].rows[0], 3), "8192");
                    execute(&actions.setting_sql(&t, source, true).unwrap());
                }
                Report::Roles | Report::Grants | Report::Access => {
                    execute(&access_query(&t, source, report, false));
                    if report != Report::Access {
                        execute(&access_query(&t, source, report, true));
                        actions.role = "dbear_analyst".into();
                    } else {
                        actions.revoke = true;
                    }
                    execute(&actions.permission_sql(&t, report, source).unwrap());
                }
                _ => {
                    let items = tasks(&t, report, source);
                    assert!(items.len() >= 2, "{report:?}");
                    for item in items {
                        // These two statements require autocommit.
                        if !item.sql.starts_with("VACUUM") && !item.sql.starts_with("REINDEX") {
                            let data = execute(&item.sql);
                            if item.sql.starts_with("SELECT") {
                                assert!(!data.sets[0].rows.is_empty(), "{}", item.sql);
                            }
                        }
                    }
                }
            }
        }
        execute("ROLLBACK");
    }
}
