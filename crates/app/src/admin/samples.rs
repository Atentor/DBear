use super::Report;
use database::ResultSet;
use std::{
    collections::{HashMap, VecDeque},
    time::Instant,
};
type Row = Vec<Option<String>>;
fn num(r: &Row, col: usize) -> Option<f64> {
    r.get(col)?.as_ref()?.replace(',', ".").parse().ok()
}

pub(super) struct HealthSample {
    pub age: u64,
    pub active: Option<u64>,
    pub blocked: Option<u64>,
}

#[derive(Default)]
pub(super) struct Samples {
    top: HashMap<Vec<Option<String>>, [f64; 4]>,
    previous: Option<(Instant, Row)>,
    series: VecDeque<f64>,
    rates: [Option<f64>; 2],
    bytes: HashMap<String, f64>,
}
impl Samples {
    pub(super) fn update(&mut self, report: Report, set: &mut ResultSet) {
        match report {
            Report::Health => {
                let Some(r) = set.rows.first() else { return };
                self.rates = [None, None];
                if let Some((when, old)) = self.previous.replace((Instant::now(), r.clone())) {
                    let secs = when.elapsed().as_secs_f64();
                    let same = r.get(1) == old.get(1) && r.get(10) == old.get(10);
                    if same && secs > 0.01 {
                        for (i, rate) in self.rates.iter_mut().enumerate() {
                            if let (Some(x), Some(y)) = (num(r, i + 6), num(&old, i + 6))
                                && x >= y
                            {
                                *rate = Some((x - y) / secs);
                            }
                        }
                    }
                    if self.rates[0].is_none() {
                        self.series.clear();
                    }
                    if let Some(rate) = self.rates[0] {
                        if self.series.len() == 90 {
                            self.series.pop_front();
                        }
                        self.series.push_back(rate);
                    }
                }
            }
            Report::Top => {
                let mut now = HashMap::new();
                if set.column_types.len() == set.columns.len() {
                    set.column_types
                        .splice(3..3, std::iter::repeat_n("numeric".to_string(), 5));
                }
                set.columns.splice(
                    3..3,
                    [
                        "Δ tempo (ms)",
                        "Δ chamadas",
                        "Média (ms)",
                        "Δ leituras",
                        "Δ linhas",
                    ]
                    .map(String::from),
                );
                for row in &mut set.rows {
                    if row.len() < 10 {
                        continue;
                    }
                    let key = [0, 1, 2, 8, 9].map(|i| row[i].clone()).to_vec();
                    let mut delta = [None, None, None, None, None];
                    if let [Some(c), Some(t), Some(b), Some(l)] = [3, 4, 5, 6].map(|i| num(row, i))
                    {
                        let counts = [c, t, b, l];
                        if let Some(prior) = self.top.get(&key)
                            && counts.iter().zip(prior).all(|(x, y)| x >= y)
                        {
                            let calls = c - prior[0];
                            let time = t - prior[1];
                            delta = [
                                Some(format!("{time:.3}")),
                                Some(calls.to_string()),
                                (calls > 0.).then(|| format!("{:.3}", time / calls)),
                                Some((b - prior[2]).to_string()),
                                Some((l - prior[3]).to_string()),
                            ];
                        }
                        now.insert(key, counts);
                    }
                    row.splice(3..3, delta);
                }
                if !self.top.is_empty() {
                    set.rows.sort_by(|a, b| {
                        num(b, 3)
                            .unwrap_or(-1.)
                            .total_cmp(&num(a, 3).unwrap_or(-1.))
                    });
                }
                self.top = now;
            }
            Report::Tables if set.columns.get(2).is_some_and(|s| s == "Bytes") => {
                let mut next = HashMap::new();
                if set.column_types.len() == set.columns.len() {
                    set.column_types.insert(3, "numeric".into());
                }
                set.columns.insert(3, "Δ bytes".into());
                for r in &mut set.rows {
                    let key = r[1].clone().unwrap_or_default();
                    let change = num(r, 2).and_then(|n| {
                        next.insert(key.clone(), n);
                        self.bytes.get(&key).map(|old| (n - old).to_string())
                    });
                    r.insert(3, change);
                }
                self.bytes = next;
            }
            _ => {}
        }
    }

    pub(super) fn last_health(&self) -> Option<HealthSample> {
        let (when, row) = self.previous.as_ref()?;
        let count = |i: usize| row.get(i)?.as_deref()?.parse().ok();
        Some(HealthSample {
            age: when.elapsed().as_secs(),
            active: count(2),
            blocked: count(4),
        })
    }
    pub(super) fn mysql_limited(set: &mut ResultSet) {
        // Position counters to match the six health cards. Do not report
        // unavailable activity as zero or estimate transactions from commits.
        let keys = [
            "",
            "",
            "Threads_running",
            "",
            "",
            "Threads_connected",
            "",
            "Innodb_buffer_pool_reads",
            "Innodb_buffer_pool_read_requests",
            "Slow_queries",
            "",
            "Uptime",
            "Created_tmp_disk_tables",
            "Innodb_row_lock_time",
            "Aborted_connects",
        ];
        let row = keys
            .iter()
            .map(|name| {
                set.rows.iter().find_map(|r| {
                    (r.first()?.as_deref()? == *name)
                        .then(|| r.get(1).cloned().flatten())
                        .flatten()
                })
            })
            .collect();
        *set = ResultSet {
            columns: keys.map(String::from).to_vec(),
            rows: vec![row],
            ..Default::default()
        };
    }
    pub(super) fn details(set: &mut ResultSet, engine: database::Engine) {
        let Some(values) = set.rows.pop() else { return };
        let names = std::mem::take(&mut set.columns);
        let names_len = names.len();
        let basic =
            engine == database::Engine::MySql && names.first().is_some_and(String::is_empty);
        set.columns = ["Indicador", "Valor", "Fonte"].map(String::from).to_vec();
        set.column_types.clear();
        set.column_keys.clear();
        set.rows = names
            .into_iter()
            .zip(values)
            .enumerate()
            .filter(|(_, (name, _))| !basic || !name.is_empty())
            .map(|(i, (name, value))| {
                let source = if basic {
                    "SHOW GLOBAL STATUS"
                } else if engine == database::Engine::SqlServer {
                    match i {
                        0 => "SYSDATETIME()",
                        1 | 12 | 13 if names_len > 12 => "sys.dm_os_sys_info",
                        2..=5 => "sys.dm_exec_sessions / requests",
                        8 if names_len <= 12 => "DB_NAME()",
                        9 if names_len <= 12 => "ORIGINAL_LOGIN()",
                        1 | 10 => "SERVERPROPERTY",
                        11 => "sys.configurations / @@MAX_CONNECTIONS",
                        _ => "sys.dm_os_performance_counters",
                    }
                } else if engine == database::Engine::MySql {
                    match i {
                        0 => "NOW()",
                        1 => "@@server_uuid",
                        3 => "performance_schema.events_transactions_current",
                        4 => "performance_schema.data_lock_waits",
                        6 => "performance_schema.events_transactions_summary_global_by_event_name",
                        10 => "VERSION()",
                        11 => "@@max_connections",
                        16 => "@@global.read_only",
                        17 => "@@event_scheduler",
                        _ => "performance_schema.global_status",
                    }
                } else if engine == database::Engine::PostgreSql {
                    match i {
                        0 => "now()",
                        1 => "pg_postmaster_start_time()",
                        2..=4 => "pg_stat_activity",
                        11 => "max_connections",
                        _ if name == "Cobertura da atividade" => "pg_stat_activity",
                        _ => "pg_stat_database",
                    }
                } else {
                    match i {
                        0 => "SYSDATE",
                        1 | 10 => "V$INSTANCE",
                        2..=5 => "V$SESSION",
                        _ => "V$SYSSTAT",
                    }
                };
                vec![Some(name), value, Some(source.to_string())]
            })
            .collect();
    }
    pub(super) fn health(&self, ui: &mut egui::Ui) -> Option<super::Intent> {
        use super::Intent;
        use egui::{pos2, vec2};
        use theme::Icon;
        let (_, row) = self.previous.as_ref()?;
        let p = ui::palette(ui);
        if row.iter().skip(2).take(3).any(Option::is_none) {
            ui.colored_label(
                p.warning,
                "Cobertura parcial da atividade. Há sessões sem estado disponível nesta coleta.",
            );
        }
        let width = ui.available_width();
        let count = if width >= 676. {
            6
        } else if width >= 350. {
            3
        } else {
            2
        };
        let compact = width < 540.;
        let mut choice = None;
        let metrics = [
            ("Ativas", Icon::Activity, "Abrir monitor de sessões"),
            (
                "Ociosas em TX",
                Icon::Clock,
                "Investigar transações abertas",
            ),
            (
                "Bloqueadas",
                Icon::Lock,
                "Analisar bloqueios no monitor de sessões",
            ),
            ("Sessões", Icon::Users, "Abrir monitor de sessões"),
            ("Transações/s", Icon::ChartColumn, "Investigar o Top SQL"),
            ("Leituras/s", Icon::HardDrive, "Ver leituras no Top SQL"),
        ];
        let gap = 6.;
        let w = ((width - gap * (count - 1) as f32) / count as f32)
            .floor()
            .max(60.);
        for (group, items) in metrics.chunks(count).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (offset, &(name, icon, hint)) in items.iter().enumerate() {
                    let i = group * count + offset;
                    let value = if i < 4 {
                        row.get(i + 2).cloned().flatten()
                    } else {
                        self.rates[i - 4].map(|r| format!("{r:.1}"))
                    };
                    let unavailable = if i < 3 { "Indisp." } else { "—" };
                    let text = value.as_deref().unwrap_or(unavailable);
                    let (rect, button) = ui.allocate_exact_size(
                        vec2(w, if compact { 48. } else { 58. }),
                        egui::Sense::click(),
                    );
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            format!("{name} {text}"),
                        )
                    });
                    let hover = button.hovered() || button.has_focus();
                    let color = if i == 2 && num(row, 4).is_some_and(|n| n > 0.) {
                        p.danger
                    } else if i == 1 && num(row, 3).is_some_and(|n| n > 0.) {
                        p.warning
                    } else {
                        p.accent
                    };
                    let painter = ui.painter();
                    painter.rect_filled(rect, 5., if hover { p.tint } else { p.subtle });
                    if hover {
                        painter.rect_stroke(
                            rect,
                            5.,
                            egui::Stroke::new(1., p.accent),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let at = |x: f32, y: f32| pos2(rect.left() + x, rect.top() + y);
                    let clipped = painter.with_clip_rect(rect.shrink(2.).intersect(ui.clip_rect()));
                    clipped.text(
                        at(9., if compact { 12. } else { 15. }),
                        egui::Align2::LEFT_CENTER,
                        name,
                        egui::FontId::proportional(12.),
                        p.muted,
                    );
                    clipped.text(
                        at(9., if compact { 33. } else { 39. }),
                        egui::Align2::LEFT_CENTER,
                        text,
                        theme::bold(if compact { 17. } else { 20. }),
                        color,
                    );
                    if w > 88. && text.len() < 8 {
                        ui::glyph(
                            ui,
                            at(w - 15., if compact { 33. } else { 39. }),
                            if hover { Icon::ArrowUpRight } else { icon },
                            15.,
                            if hover { color } else { p.muted },
                        );
                    }
                    if button
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!(
                            "{name} · {}\n{hint}",
                            value
                                .as_deref()
                                .unwrap_or(if i < 3 { "Indisponível" } else { "—" })
                        ))
                        .clicked()
                    {
                        choice = Some(match i {
                            1 => Intent::Visit(Report::Tx, None),
                            4 | 5 => Intent::Visit(Report::Top, None),
                            _ => Intent::Sessions(None),
                        });
                    }
                }
            });
        }
        if self.series.len() > 1 {
            ui.horizontal(|ui| {
                ui.small("Transações/s");
                let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), if compact { 24. } else { 36. }),
                    egui::Sense::hover(),
                );
                let rect = rect.shrink2(vec2(1., 3.));
                let max = self.series.iter().copied().fold(1_f64, f64::max);
                let points = self
                    .series
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        pos2(
                            rect.left() + rect.width() * i as f32 / (self.series.len() - 1) as f32,
                            rect.bottom() - rect.height() * (v / max) as f32,
                        )
                    })
                    .collect::<Vec<_>>();
                ui::rule(ui, rect.left_bottom(), rect.right_bottom());
                if let Some(pos) = response.hover_pos() {
                    let i = (((pos.x - rect.left()) / rect.width()).clamp(0., 1.)
                        * (points.len() - 1) as f32)
                        .round() as usize;
                    ui.painter().circle_filled(points[i], 3., p.accent);
                    response.on_hover_text(format!(
                        "Coleta {} de {} · {:.2} transações/s",
                        i + 1,
                        points.len(),
                        self.series[i]
                    ));
                }
                ui.painter()
                    .add(egui::Shape::line(points, egui::Stroke::new(1.7, p.accent)));
            });
        } else if self.rates[0].is_none() {
            ui.label(
                egui::RichText::new(
                    "Atualize novamente ou escolha um intervalo para calcular as taxas.",
                )
                .color(p.muted)
                .size(12.),
            );
        }
        choice
    }
}
#[test]
fn mysql_health_fallback_keeps_missing_counters_unknown() {
    let mut samples = Samples::default();
    let mut set = ResultSet {
        rows: vec![vec![Some("Threads_running".into()), Some("3".into())]],
        ..Default::default()
    };
    Samples::mysql_limited(&mut set);
    samples.update(Report::Health, &mut set);
    let state = samples.last_health().unwrap();
    assert_eq!((state.active, state.blocked), (Some(3), None));
    Samples::details(&mut set, database::Engine::MySql);
    assert_eq!(set.rows[0][2].as_deref(), Some("SHOW GLOBAL STATUS"));
}

#[test]
fn health_sample_preserves_unknown_activity_and_measured_zero() {
    let mut samples = Samples::default();
    let mut set = ResultSet {
        rows: vec![vec![None, None, None, None, None, Some("8".into())]],
        ..Default::default()
    };
    samples.update(Report::Health, &mut set);
    let partial = samples.last_health().unwrap();
    assert_eq!((partial.active, partial.blocked), (None, None));

    set.rows[0][2] = Some("0".into());
    set.rows[0][4] = Some("2".into());
    samples.update(Report::Health, &mut set);
    let complete = samples.last_health().unwrap();
    assert_eq!((complete.active, complete.blocked), (Some(0), Some(2)));
}

#[test]
fn period_average_requires_matching_key_and_continuity() {
    let mut samples = Samples::default();
    let mut update = |calls: &str, ms: &str, start: &str| {
        let mut set = ResultSet {
            columns: vec![String::new(); 10],
            rows: vec![
                ["a", "b", "q", calls, ms, "40", "15", "select", "1", start]
                    .map(|v| Some(v.to_owned()))
                    .to_vec(),
            ],
            ..Default::default()
        };
        samples.update(Report::Top, &mut set);
        set.rows.remove(0)
    };
    assert_eq!(update("12", "100", "one")[5], None);
    assert_eq!(update("14", "116", "one")[5].as_deref(), Some("8.000"));
    assert_eq!(update("1", "2", "one")[5], None);
    assert_eq!(update("5", "32", "two")[5], None);
}
