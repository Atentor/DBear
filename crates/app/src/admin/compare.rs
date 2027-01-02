use super::{App, Engine, Id, Report, ReportView, ResultSet, SessionContext, ident};
use crate::model::{Dialog, Output};
#[cfg(windows)]
mod archive;
mod migration;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::SystemTime,
};

type Row = Vec<Option<String>>;
#[derive(Clone)]
pub(crate) struct Snapshot {
    offline: bool,
    title: String,
    at: SystemTime,
    context: SessionContext,
    id: Id,
    engine: Engine,
    report: Option<Report>,
    partial: bool,
    columns: Vec<String>,
    rows: Vec<Row>,
}
pub(crate) struct Comparison {
    target: Result<Snapshot, String>,
    keys: BTreeSet<usize>,
    compared: bool,
    result: Result<Vec<Delta>, String>,
    selected: BTreeSet<usize>,
    plan: migration::Plan,
    #[cfg(windows)]
    storage: archive::Storage,
}
struct Delta {
    key: String,
    change: String,
    ddl: Option<String>,
    source: Option<usize>,
    only_target: Option<usize>,
}

fn within_limits(columns: &[String], rows: &[Row]) -> bool {
    !columns.is_empty()
        && rows.len() <= 20_000
        && columns.len().saturating_mul(rows.len()) <= 200_000
        && rows
            .iter()
            .flatten()
            .flatten()
            .chain(columns.iter())
            .map(String::len)
            .sum::<usize>()
            <= 8 * 1024 * 1024
}

fn default_keys(snapshot: Option<&Snapshot>) -> BTreeSet<usize> {
    match snapshot.map(|s| (s.engine, s.report)) {
        Some((_, Some(Report::Dependencies))) => (0..6).collect(),
        Some((Engine::Oracle, Some(Report::Code | Report::Constraints))) => {
            BTreeSet::from([0, 1, 2])
        }
        Some((_, Some(Report::Structure | Report::Code | Report::Constraints))) => {
            BTreeSet::from([0, 1])
        }
        _ => BTreeSet::from([0]),
    }
}

fn index<'a>(
    rows: &'a [Row],
    keys: &BTreeSet<usize>,
) -> Result<BTreeMap<Vec<&'a str>, usize>, String> {
    let mut map = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        let key = keys
            .iter()
            .map(|&n| {
                row.get(n)
                    .and_then(Option::as_deref)
                    .ok_or("Chave com NULL. Selecione outras colunas.")
            })
            .collect::<Result<Vec<_>, _>>()?;
        if map.insert(key, i).is_some() {
            return Err("Chave duplicada. Inclua outra coluna na chave.".into());
        }
    }
    Ok(map)
}
fn brief(v: &Option<String>) -> String {
    v.as_ref().map_or_else(
        || "NULL".into(),
        |v| {
            let mut it = v.chars();
            let part: String = it.by_ref().take(120).collect();
            format!("{part:?}{}", if it.next().is_some() { "…" } else { "" })
        },
    )
}
// Structure snapshots can come from disk. Parse only the exact SQL Server
// type representations emitted by our catalog query, including size bounds.
fn sql_server_type(ty: &str, collation: Option<&str>) -> Option<String> {
    let number = |v: &str| {
        let n = v.parse::<u16>().ok()?;
        (v == n.to_string()).then_some(n)
    };
    let (name, args) = match ty.split_once('(') {
        Some((name, rest)) => (name, Some(rest.strip_suffix(')')?)),
        None => (ty, None),
    };
    let text = matches!(name, "char" | "varchar" | "nchar" | "nvarchar");
    let valid = match (name, args) {
        (
            "bit" | "tinyint" | "smallint" | "int" | "bigint" | "money" | "smallmoney" | "real"
            | "date" | "datetime" | "smalldatetime" | "uniqueidentifier" | "xml",
            None,
        ) => true,
        ("nvarchar" | "varchar" | "varbinary", Some("max")) => true,
        ("char" | "varchar" | "binary" | "varbinary", Some(n)) => (1..=8000).contains(&number(n)?),
        ("nchar" | "nvarchar", Some(n)) => (1..=4000).contains(&number(n)?),
        ("float", Some(n)) => matches!(number(n)?, 24 | 53),
        ("time" | "datetime2" | "datetimeoffset", Some(n)) => number(n)? <= 7,
        ("decimal" | "numeric", Some(args)) => {
            let (p, s) = args.split_once(',')?;
            let precision = number(p)?;
            (1..=38).contains(&precision) && number(s)? <= precision
        }
        _ => false,
    };
    if !valid || text != collation.is_some() {
        return None;
    }
    if let Some(name) = collation {
        // COLLATE takes an unquoted collation name, not a delimited identifier.
        if name.len() > 128
            || !name.contains('_')
            || !name.as_bytes().first()?.is_ascii_alphabetic()
            || !name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
            || matches!(
                name.to_ascii_uppercase().as_str(),
                "DATABASE_DEFAULT" | "CATALOG_DEFAULT"
            )
        {
            return None;
        }
        Some(format!("{ty} COLLATE {name}"))
    } else {
        Some(ty.into())
    }
}

fn column(row: &Row, target: &Snapshot) -> Option<String> {
    let value = |i: usize| row.get(i)?.as_deref();
    let table = value(0)?;
    let col = value(1)?;
    let ty = value(2)?;
    // Only synthesize additive, nullable, ordinary columns. No executable
    // expressions, casts, defaults, names of user-defined types or deletions.
    if value(3)? != "Y"
        || value(4).is_some()
        || !target.rows.iter().any(|r| r[0].as_deref() == Some(table))
    {
        return None;
    }
    if target.engine == Engine::SqlServer {
        // Skip generated, defaulted, sparse, encrypted and user-defined fields.
        let ty = sql_server_type(ty, value(9))?;
        if [5, 6, 11].iter().any(|&i| value(i).is_some())
            || [10, 12, 13, 14, 15]
                .iter()
                .any(|&i| !matches!(value(i), Some("0" | "false")))
            || [table, col, target.context.schema.as_str()]
                .iter()
                .any(|n| {
                    n.is_empty()
                        || n.chars().any(char::is_control)
                        || n.encode_utf16().count() > 128
                })
        {
            return None;
        }
        use database::mssql_sql::quote_ident as q;
        return Some(format!(
            "ALTER TABLE {}.{} ADD {} {ty} NULL;",
            q(&target.context.schema),
            q(table),
            q(col)
        ));
    }
    if target.engine == Engine::MySql {
        if !matches!(
            ty,
            "tinyint"
                | "smallint"
                | "mediumint"
                | "int"
                | "bigint"
                | "float"
                | "double"
                | "date"
                | "datetime"
                | "time"
                | "year"
                | "json"
                | "blob"
                | "longblob"
        ) || [5, 6, 9, 10, 11]
            .into_iter()
            .any(|i| !value(i).unwrap_or_default().is_empty())
        {
            return None;
        }
        use database::mysql_sql::quote_ident as quote;
        return Some(format!(
            "ALTER TABLE {}.{} ADD COLUMN {} {ty} NULL;",
            quote(&target.context.schema),
            quote(table),
            quote(col)
        ));
    }
    let pg = target.engine == Engine::PostgreSql;
    if pg {
        if !matches!(
            ty,
            "integer"
                | "smallint"
                | "bigint"
                | "text"
                | "boolean"
                | "uuid"
                | "date"
                | "numeric"
                | "jsonb"
                | "real"
                | "double precision"
                | "timestamp without time zone"
                | "timestamp with time zone"
                | "bytea"
        ) || !value(5).unwrap_or_default().is_empty()
            || !value(6).unwrap_or_default().is_empty()
        {
            return None;
        }
    } else if value(11) != Some("NO")
        || !matches!(ty, "DATE" | "CLOB" | "BLOB" | "NCLOB" | "NUMBER")
        || value(6).is_some()
        || value(7).is_some()
    {
        return None;
    }
    Some(format!(
        "ALTER TABLE {}.{} ADD {} {ty};",
        ident(&target.context.schema),
        ident(table),
        ident(col)
    ))
}
fn diff(a: &Snapshot, b: &Snapshot, keys: &BTreeSet<usize>) -> Result<Vec<Delta>, String> {
    if a.engine != b.engine || a.report != b.report || a.columns != b.columns {
        return Err("Selecione o mesmo motor, relatório e projeção nas duas coletas.".into());
    }
    if keys.is_empty() {
        return Err("Escolha a chave de comparação.".into());
    }
    let left = index(&a.rows, keys)?;
    let mut right = index(&b.rows, keys)?;
    let mut changes = vec![];
    let additive = a.report == Some(Report::Structure)
        && *keys == BTreeSet::from([0, 1])
        && !a.partial
        && !b.partial
        && !b.offline;
    for (k, i) in left {
        let row = &a.rows[i];
        let (change, ddl) = if let Some(j) = right.remove(&k) {
            let other = &b.rows[j];
            if row == other {
                continue;
            }
            let changes = row
                .iter()
                .zip(other)
                .enumerate()
                .filter(|(_, (x, y))| x != y)
                .map(|(n, (x, y))| format!("{}  {} → {}", a.columns[n], brief(y), brief(x)))
                .collect::<Vec<_>>();
            (changes.join(" · "), None)
        } else {
            (
                "Somente na origem".into(),
                if additive { column(row, b) } else { None },
            )
        };
        changes.push(Delta {
            key: format!("{k:?}"),
            change,
            ddl,
            source: Some(i),
            only_target: None,
        });
    }
    for (k, j) in right {
        changes.push(Delta {
            key: format!("{k:?}"),
            change: "Somente no destino".into(),
            ddl: None,
            source: None,
            only_target: Some(j),
        });
    }
    Ok(changes)
}

impl App {
    fn capture_set(&self) -> Result<Snapshot, String> {
        let tab = self
            .tab()
            .ok_or("Abra um resultado ou relatório da Central DBA.")?;
        let c = self
            .connection(tab.connection)
            .ok_or("A aba precisa de uma conexão.")?;
        let live = c.live.as_ref().ok_or("Conecte e atualize os dados.")?;
        let (set, report, partial): (&ResultSet, _, _) = if let Some(center) = tab.admin.as_ref() {
            if center.grid.masked_count() > 0
                || center.report.restricted()
                || center.busy()
                || center.error.is_some()
            {
                return Err("Relatório indisponível para captura.".into());
            }
            (
                center.data.as_ref().ok_or("Atualize o relatório.")?,
                Some(center.report),
                center.partial,
            )
        } else if let Output::Finished(out) = &tab.output {
            if tab.grid.masked_count() > 0 || tab.private_query {
                return Err(
                    "A captura está desativada para dados mascarados ou parâmetros sensíveis."
                        .into(),
                );
            }
            if tab.grid.dirty() {
                return Err("Salve ou reverta as edições antes da captura.".into());
            }
            (
                out.sets.get(tab.set).ok_or("Execute uma consulta.")?,
                None,
                out.truncated || out.cursor.is_some() || tab.object.is_some(),
            )
        } else {
            return Err("Abra uma consulta com resultados ou um relatório da Central DBA.".into());
        };
        // Compare by server field names, including snapshots saved before display labels.
        let columns = tab
            .admin
            .as_ref()
            .map_or(&set.columns, |c| &c.source_columns);
        if !within_limits(columns, &set.rows) {
            return Err("Restrinja a projeção a 20 mil linhas, 200 mil células e 8 MiB.".into());
        }
        let name = report.map_or(tab.display_name(), |r| r.title());
        Ok(Snapshot {
            title: format!("{} · {} · {name}", c.profile.name, c.context_label()),
            at: SystemTime::now(),
            offline: false,
            id: c.id,
            context: live.info.context.clone(),
            engine: c.profile.engine,
            report,
            partial,
            columns: columns.clone(),
            rows: set.rows.clone(),
        })
    }
    pub(crate) fn fleet_dialog(&mut self, ctx: &egui::Context) {
        let mut selected = None;
        let modal = ui::dialog(ctx, egui::Id::unique("fleet"), 890., |ui| {
            ui.heading("Inventário de conexões");
            let top = ui.cursor().min.y;
            self.ledger.show(ui);
            self.tunnels.show(ui);
            let used = ui.cursor().min.y - top;
            ui.label("Somente leitura · nenhuma conexão é iniciada pela coleta. Abra a Central DBA para atualizar os indicadores de um perfil.");
            egui::ScrollArea::both()
                .max_height((ui::dialog_body_height(ctx) - used - 145.).clamp(55., 500.))
                .show(ui, |ui| {
                    egui::Grid::new("fleet-grid").striped(true).show(ui, |ui| {
                        for h in [
                            "Perfil",
                            "Destino",
                            "Versão",
                            "Transação",
                            "Saúde · última coleta",
                            "",
                        ] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for c in &self.connections {
                            let p = &c.profile;
                            let title = if p.production {
                                format!("PROD · {}", p.name)
                            } else {
                                p.name.clone()
                            };
                            ui.label(title);
                            ui.label(format!(
                                "{} · {}:{} / {}",
                                p.engine, p.host, p.port, p.database
                            ));
                            if let Some(live) = &c.live {
                                ui.label(&live.info.version)
                                    .on_hover_text(c.context_label());
                                ui.label(live.activity.label());
                                if let Some(center) = self
                                    .tabs
                                    .iter()
                                    .find(|t| t.connection == Some(c.id) && t.admin.is_some())
                                    .and_then(|t| t.admin.as_ref())
                                    && let Some(health) = center.samples.last_health()
                                {
                                    let p = ui::palette(ui);
                                    let age = health.age;
                                    let (text, color) = match (health.active, health.blocked) {
                                        (Some(active), Some(blocked)) => (
                                            format!(
                                                "{active} ativas · {blocked} bloqueadas · {age} s"
                                            ),
                                            if age > 60 || blocked > 0 {
                                                p.warning
                                            } else {
                                                p.muted
                                            },
                                        ),
                                        _ => (format!("Atividade parcial · {age} s"), p.warning),
                                    };
                                    ui.colored_label(color, text);
                                } else {
                                    ui.weak("Sem coleta");
                                }
                            } else {
                                ui.weak("Desconectado");
                                ui.weak("—");
                                ui.weak("—");
                            }
                            if ui
                                .button(if c.live.is_some() {
                                    "Central DBA"
                                } else {
                                    "Conectar"
                                })
                                .clicked()
                            {
                                selected = Some(c.id);
                            }
                            ui.end_row();
                        }
                    });
                });
            if ui.button("Fechar").clicked() {
                ui.close();
            }
        });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        self.persist_operations();
        if modal.should_close() || selected.is_some() {
            self.ledger.close_review();
            self.dialog = None;
        }
        if let Some(id) = selected {
            self.open_admin(id);
        }
    }

    pub(crate) fn start_comparison(&mut self) {
        let target = self.capture_set();
        let keys = default_keys(target.as_ref().ok());
        self.dialog = Some(Dialog::Comparison(Box::new(Comparison {
            target,
            keys,
            compared: false,
            result: Ok(vec![]),
            selected: Default::default(),
            plan: Default::default(),
            #[cfg(windows)]
            storage: Default::default(),
        })));
    }
    pub(crate) fn compare_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Comparison(mut state)) = self.dialog.take() else {
            return;
        };
        let mut capture = false;
        let mut clear = false;
        let mut ddl = None;
        let modal = ui::dialog(ctx, egui::Id::unique("compare"), 820., |ui| {
            let p = ui::palette(ui);
            ui.heading("Comparar resultados e ambientes");
            ui.label("Capture a origem, abra o destino e volte a esta janela.");
            #[cfg(windows)]
            ui.label(
                "Salvar inclui todos os valores no arquivo protegido deste usuário do Windows.",
            );
            #[cfg(windows)]
            if state.archive_buttons(ui, &mut self.snapshot) {
                return;
            }
            if let Some(a) = &self.snapshot {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "Origem · {} · {} linhas · há {} s",
                        a.title,
                        a.rows.len(),
                        a.at.elapsed().unwrap_or_default().as_secs()
                    ));
                    clear = ui.button("Descartar").clicked();
                });
            }
            let b = match &state.target {
                Ok(b) => b,
                Err(e) => {
                    ui.label(e);
                    return;
                }
            };
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Destino · {} · {} linhas", b.title, b.rows.len()));
                if b.offline {
                    ui.colored_label(p.warning, "Arquivo · apenas comparação");
                }
                capture = ui.button("Usar como origem").clicked();
            });
            ui.weak("Inclui todas as linhas carregadas, mesmo as ocultas pelo filtro local.");
            let Some(a) = &self.snapshot else {
                if ui.button("Fechar").clicked() {
                    ui.close();
                }
                return;
            };
            if a.partial || b.partial {
                ui.colored_label(
                    p.warning,
                    "Cobertura parcial. Uma linha ausente pode estar fora do recorte.",
                );
            }
            ui.horizontal_wrapped(|ui| {
                ui.strong("Chave");
                for (i, name) in b.columns.iter().enumerate() {
                    let active = state.keys.contains(&i);
                    if ui.selectable_label(active, name).clicked() {
                        if active {
                            state.keys.remove(&i);
                        } else {
                            state.keys.insert(i);
                        }
                        state.compared = false;
                        state.result = Ok(vec![]);
                        state.selected.clear();
                    }
                }
                if ui.button("Comparar").clicked() {
                    state.compared = true;
                    state.result = diff(a, b, &state.keys);
                    state.plan = Default::default();
                    state.selected.clear();
                }
            });
            match &state.result {
                Err(e) => {
                    ui.colored_label(p.warning, e);
                }
                Ok(changes) => {
                    if state.compared {
                        ui.strong(format!("{} diferenças · destino → origem", changes.len()));
                    }
                    egui::ScrollArea::both()
                        .max_height((ui::dialog_body_height(ctx) - 242.).clamp(100., 420.))
                        .show_rows(ui, 21., changes.len(), |ui, range| {
                            for n in range {
                                let d = &changes[n];
                                ui.horizontal(|ui| {
                                    if d.ddl.is_some() {
                                        let mut selected = state.selected.contains(&n);
                                        if ui.checkbox(&mut selected, "Incluir").changed() {
                                            if selected {
                                                state.selected.insert(n);
                                            } else {
                                                state.selected.remove(&n);
                                            }
                                        }
                                        if selected {
                                            state.plan.select(ui, a, b, changes, n);
                                        }
                                    }
                                    ui.add(
                                        egui::Label::new(format!("{} · {}", d.key, d.change))
                                            .extend(),
                                    );
                                });
                            }
                        });
                    if !state.selected.is_empty() {
                        ddl = state.plan.review(ui, a, b, changes, &state.selected);
                    }
                }
            }
            if ui.button("Fechar").clicked() {
                ui.close();
            }
        });
        if clear {
            self.snapshot = None;
            return;
        }
        if capture {
            self.snapshot = state.target.ok();
            return;
        }
        if let Some(script) = ddl
            && let Ok(b) = &state.target
        {
            let valid = self.connection(Some(b.id)).is_some_and(|c| {
                !b.offline
                    && !c.profile.read_only
                    && c.live
                        .as_ref()
                        .is_some_and(|l| b.context.same_session(&l.info.context))
            });
            if valid
                && self.capture_set().is_ok_and(|latest| {
                    latest.rows == b.rows
                        && latest.report == b.report
                        && latest.id == b.id
                        && !latest.partial
                })
            {
                self.new_tab(Some("Migração · revisar".into()), script, Some(b.id));
                let tab = self.tab_mut().unwrap();
                tab.mark_generated();
                tab.expected = Some(super::Expected::structure(
                    b.context.clone(),
                    b.rows.clone(),
                ));
            } else {
                self.notice = Some(
                    "Destino alterado, indisponível ou protegido. Atualize e compare novamente."
                        .into(),
                );
            }
        } else if !modal.should_close() {
            self.dialog = Some(Dialog::Comparison(state));
        }
    }
}

#[test]
fn composite_key_and_null_handling() {
    let rows = vec![
        vec![Some("a".into()), Some("1".into())],
        vec![Some("a".into()), Some("2".into())],
    ];
    assert!(index(&rows, &BTreeSet::from([0])).is_err());
    assert_eq!(index(&rows, &BTreeSet::from([0, 1])).unwrap().len(), 2);
    assert!(index(&[vec![None]], &BTreeSet::from([0])).is_err());
}
