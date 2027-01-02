//! Read-only calendar. Jobs and history remain independent queries: viewing the
//! schedule does not require access to the scheduler's execution log.
use super::{Engine, Report, ResultSet, Ui};
use std::{collections::BTreeMap, time::Instant};

#[derive(Default)]
pub(super) struct Calendar {
    jobs: Option<Batch>,
    history: Option<Batch>,
    pub(super) grid: bool,
    filter: String,
    failures: bool,
    date: Option<String>,
    month: Option<String>,
    job: Option<Key>,
    page: usize,
}

struct Batch {
    at: Instant,
    partial: bool,
    events: Vec<Entry>,
}

#[derive(PartialEq, Eq, Clone)]
struct Key {
    user: String,
    id: String,
    database: String,
}

struct Entry {
    key: Key,
    name: String,
    when: Option<String>,
    zone: String,
    status: String,
    failure: bool,
    details: String,
    search: String,
}

impl Calendar {
    pub(super) fn collect(
        &mut self,
        report: Report,
        engine: Engine,
        set: &ResultSet,
        partial: bool,
    ) {
        let history = report == Report::Runs;
        let pg = engine == Engine::PostgreSql;
        let mut events = Vec::new();
        for row in &set.rows {
            let cell = |n: usize| row.get(n).and_then(Option::as_deref).unwrap_or("");
            if cell(0).is_empty() {
                continue;
            }
            let key = Key {
                user: cell(2).into(),
                // SQL Server Agent may reuse a name after a job is recreated.
                id: if engine == Engine::SqlServer && !cell(3).is_empty() {
                    cell(3).into()
                } else {
                    cell(0).into()
                },
                database: if pg { cell(3).into() } else { String::new() },
            };
            let name = match (pg, history) {
                (true, false) if !cell(1).is_empty() => format!("{}  #{}", cell(1), cell(0)),
                (true, _) => format!("Job #{}", cell(0)),
                (false, _) => cell(0).into(),
            };
            let status = cell(4).to_uppercase();
            let failure = if engine == Engine::SqlServer {
                history && matches!(status.as_str(), "FAILED" | "CANCELED")
            } else if history {
                matches!(status.as_str(), "FAILED" | "BROKEN" | "CHAIN_STALLED")
                    || (!pg && cell(8).parse::<i64>().is_ok_and(|code| code != 0))
            } else {
                !pg && (cell(8).parse::<u64>().is_ok_and(|n| n > 0) || status == "BROKEN")
            };
            let when = if history {
                valid_time(cell(5))
            } else if pg {
                if status == "ACTIVE" {
                    next_cron(cell(7), cell(5))
                } else {
                    None
                }
            } else if (matches!(engine, Engine::MySql | Engine::SqlServer) && status == "ENABLED")
                || cell(11) == "TRUE"
            {
                valid_time(cell(5))
            } else {
                None
            };
            let details = set
                .columns
                .iter()
                .zip(row)
                .enumerate()
                // Keep arbitrary Oracle server output out of the calendar cache.
                .filter(|(i, _)| pg || !history || *i < 14)
                .filter_map(|(_, (label, value))| Some(format!("{label}  {}", value.as_deref()?)))
                .collect::<Vec<_>>()
                .join("   ·   ");
            let search = format!("{} {} {}", name, status, details).to_lowercase();
            events.push(Entry {
                key,
                name,
                zone: cell(6).into(),
                status,
                failure,
                when,
                details,
                search,
            });
        }
        let batch = Some(Batch {
            at: Instant::now(),
            partial,
            events,
        });
        if history {
            self.history = batch
        } else {
            self.jobs = batch
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, engine: Engine, report: Report) -> Option<Report> {
        let mut next = None;
        let pg = engine == Engine::PostgreSql;
        ui.small(if pg {
            "pg_cron · Jobs ativos continuam no servidor após fechar o DBear. A atualização e os alertas locais param ao sair."
        } else if engine == Engine::SqlServer {
            "SQL Server Agent · Histórico em msdb. A agenda em sysjobschedules é atualizada a cada 20 minutos."
        } else if engine == Engine::MySql {
            "MySQL Event Scheduler · A agenda informa o início ou a execução única de cada evento. Consulte o estado do agendador na grade."
        } else {
            "Oracle Scheduler · Jobs habilitados continuam no servidor após fechar o DBear. A atualização e os alertas locais param ao sair."
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.grid, false, "Calendário");
            ui.selectable_value(&mut self.grid, true, "Grade da coleta");
            let sources = [(Report::Jobs, "Agenda", &self.jobs), (Report::Runs, "Histórico", &self.history)];
            for (r,title,batch) in sources {
                let suffix = batch.as_ref().map_or_else(
                    || "carregar".to_string(),
                    |b| format!("{}{} · {} s", b.events.len(), if b.partial {"*"} else {""}, b.at.elapsed().as_secs())
                );
                if ui.selectable_label(report == r, format!("{title}  {suffix}"))
                    .on_hover_text("Abrir e atualizar esta coleta. A outra permanece em memória enquanto o calendário estiver aberto.")
                    .clicked() {
                    self.page = 0;
                    next = Some(r);
                }
            }
        });
        if self.grid {
            return next;
        }
        let mut entries = Vec::new();
        let filter = self.filter.trim().to_lowercase();
        for (history, batch) in [(false, &self.jobs), (true, &self.history)] {
            if let Some(batch) = batch {
                for event in &batch.events {
                    if self.job.as_ref().is_none_or(|key| key == &event.key)
                        && (!self.failures || event.failure)
                        && event.search.contains(&filter)
                    {
                        entries.push((history, event));
                    }
                }
            }
        }
        entries.sort_by(|a, b| {
            (a.0 != (report == Report::Runs))
                .cmp(&(b.0 != (report == Report::Runs)))
                .then_with(|| a.1.when.is_none().cmp(&b.1.when.is_none()))
                .then_with(|| {
                    if a.0 {
                        b.1.when.cmp(&a.1.when)
                    } else {
                        a.1.when.cmp(&b.1.when)
                    }
                })
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} registros", entries.len()));
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Job, executor ou estado")
                    .desired_width(185.),
            );
            if (engine != Engine::MySql && ui.checkbox(&mut self.failures, "Com falha").changed())
                || search.changed()
            {
                self.page = 0;
                self.date = None;
                self.month = None;
            }
            if let Some(key) = &self.job
                && ui.button(format!("{} · {}  ×", key.user, key.id)).clicked()
            {
                self.job = None;
                self.page = 0;
            }
        });
        ui.small(if pg {
            "Horário local do agendador. Estimativa na coleta, sem ajuste por horário de verão ou sobreposição. Sem data para agendas por segundos ou sem previsão em 366 dias. * Recorte de até 500 execuções."
        } else if engine == Engine::SqlServer {
            "Horário local do servidor. O histórico mostra o resultado do job completo, até 950 execuções visíveis."
        } else if engine == Engine::MySql {
            "O histórico mostra apenas o último início registrado por evento visível. O MySQL não informa o sucesso da execução nessa coleta."
        } else {
            "Horário local de cada execução. Próxima informada pelo Scheduler. * Recorte. O histórico exibe até 500 execuções visíveis."
        });
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if entries.is_empty() {
                    ui.weak("Nenhum registro visível com esses filtros.");
                    return;
                }
                let prior = self.date.clone();
                month_grid(ui, &entries, &mut self.month, &mut self.date);
                if self.date != prior {
                    self.page = 0;
                }
                if let Some(day) = &self.date {
                    entries
                        .retain(|(_, e)| e.when.as_ref().map_or("Sem data", |s| &s[..10]) == day);
                }
                const SIZE: usize = 50;
                let pages = entries.len().div_ceil(SIZE);
                self.page = self.page.min(pages.saturating_sub(1));
                if pages > 1 {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(self.page > 0, egui::Button::new("Anterior"))
                            .clicked()
                        {
                            self.page -= 1;
                        }
                        ui.label(format!("{} / {pages}", self.page + 1));
                        if ui
                            .add_enabled(self.page + 1 < pages, egui::Button::new("Próxima"))
                            .clicked()
                        {
                            self.page += 1;
                        }
                    });
                }
                let mut last = None;
                for (idx, (history, event)) in
                    entries.iter().enumerate().skip(self.page * SIZE).take(SIZE)
                {
                    let day = event.when.as_ref().map_or("Sem data", |s| &s[..10]);
                    if last != Some((history, day)) {
                        ui.separator();
                        let source = if *history { "Histórico" } else { "Agenda" };
                        ui.strong(format!("{source} · {day}"));
                        last = Some((history, day));
                    }
                    let time = event.when.as_ref().map_or("—", |s| &s[11..]);
                    let kind = if *history {
                        "Execução"
                    } else if pg {
                        "Previsão"
                    } else if engine == Engine::MySql {
                        "Início"
                    } else {
                        "Próxima"
                    };
                    let label = format!(
                        "{time} {}  ·  {kind}  ·  {}  ·  {} {}  ·  {}",
                        event.zone, event.name, event.key.user, event.key.database, event.status
                    );
                    let color = if event.failure {
                        ui::palette(ui).danger
                    } else {
                        ui::palette(ui).text
                    };
                    egui::CollapsingHeader::new(egui::RichText::new(label).color(color))
                        .id_salt(("job", idx, &event.name, &event.when))
                        .show(ui, |ui| {
                            ui.label(&event.details);
                            if ui.button("Agenda e execuções deste job").clicked() {
                                self.job = Some(event.key.clone());
                                self.filter.clear();
                                self.page = 0;
                                self.failures = false;
                                self.date = None;
                                self.month = None;
                                next = Some(if *history { Report::Jobs } else { Report::Runs });
                            }
                        });
                }
            });
        next
    }
}

fn month_grid(
    ui: &mut Ui,
    entries: &[(bool, &Entry)],
    month: &mut Option<String>,
    date: &mut Option<String>,
) {
    let mut counts = BTreeMap::<&str, (usize, usize, usize)>::new();
    for (history, event) in entries {
        let day = event.when.as_ref().map_or("Sem data", |s| &s[..10]);
        let stats = counts.entry(day).or_default();
        stats.0 += usize::from(!history);
        stats.1 += usize::from(*history);
        stats.2 += usize::from(event.failure);
    }
    let months = counts
        .keys()
        .copied()
        .filter(|&k| k != "Sem data")
        .map(|k| &k[..7])
        .collect::<std::collections::BTreeSet<_>>();
    if date
        .as_ref()
        .is_some_and(|day| !counts.contains_key(day.as_str()))
    {
        *date = None;
    }
    if month.as_ref().is_none_or(|m| !months.contains(m.as_str())) {
        *month = entries
            .iter()
            .find_map(|(history, e)| {
                if *history {
                    None
                } else {
                    Some(e.when.as_ref()?[..7].to_string())
                }
            })
            .or_else(|| months.last().map(|s| s.to_string()));
    }
    ui.horizontal_wrapped(|ui| {
        if !months.is_empty() {
            egui::ComboBox::from_id_salt("calendar-month")
                .selected_text(month.as_deref().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for key in months {
                        if ui.selectable_value(month, Some(key.into()), key).clicked() {
                            *date = None;
                        }
                    }
                });
        }
        ui.selectable_value(date, None, "Todas as datas");
        if let Some((upcoming, history, _)) = counts.get("Sem data") {
            ui.selectable_value(
                date,
                Some("Sem data".into()),
                format!("Sem data ({})", upcoming + history),
            );
        }
    });
    let Some(m) = month else { return };
    let Some(first) = Date::parse(&format!("{m}-01")) else {
        return;
    };
    if ui.available_width() < 330. {
        egui::ComboBox::from_id_salt("calendar-day")
            .selected_text(date.as_deref().unwrap_or("Escolher dia"))
            .show_ui(ui, |ui| {
                for (&day, &(a, b, _)) in &counts {
                    if day.starts_with(m.as_str()) {
                        ui.selectable_value(date, Some(day.into()), format!("{day} · {}", a + b));
                    }
                }
            });
        return;
    }
    let p = ui::palette(ui);
    let offset = (first.weekday() + 6) % 7;
    let length = first.days();
    ui.columns(7, |columns| {
        for (col, weekday) in columns
            .iter_mut()
            .zip(["Seg", "Ter", "Qua", "Qui", "Sex", "Sáb", "Dom"])
        {
            col.weak(weekday);
        }
    });
    for week in 0..(offset + length).div_ceil(7) {
        ui.columns(7, |columns| {
            for (i, col) in columns.iter_mut().enumerate() {
                let n = i as u32 + 7 * week + 1;
                if n <= offset || n > offset + length {
                    continue;
                }
                let d = n - offset;
                let key = format!("{m}-{d:02}");
                let Some((a, b, f)) = counts.get(key.as_str()) else {
                    col.weak(d.to_string());
                    continue;
                };
                let color = if *f > 0 { p.danger } else { p.accent };
                let text = egui::RichText::new(format!("{d} · {}", a + b)).color(color);
                if col
                    .selectable_label(date.as_ref() == Some(&key), text)
                    .on_hover_text(format!("{a} agendamentos · {b} execuções · {f} com falha"))
                    .clicked()
                {
                    *date = if date.as_ref() == Some(&key) {
                        None
                    } else {
                        Some(key)
                    };
                }
            }
        });
    }
}

#[derive(Clone, Copy)]
struct Date {
    year: u32,
    month: u32,
    day: u32,
}
impl Date {
    fn parse(s: &str) -> Option<Self> {
        if !s.is_ascii() || s.len() != 10 {
            return None;
        }
        let date = Self {
            year: s[..4].parse().ok()?,
            month: s[5..7].parse().ok()?,
            day: s[8..].parse().ok()?,
        };
        (date.year > 0
            && (1..=12).contains(&date.month)
            && (1..=date.days()).contains(&date.day)
            && &s[4..5] == "-"
            && &s[7..8] == "-")
            .then_some(date)
    }
    fn days(self) -> u32 {
        match self.month {
            2 if self.year.is_multiple_of(400)
                || (self.year.is_multiple_of(4) && !self.year.is_multiple_of(100)) =>
            {
                29
            }
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }
    fn advance(&mut self) {
        self.day += 1;
        if self.day > self.days() {
            self.day = 1;
            self.month += 1;
            if self.month > 12 {
                self.month = 1;
                self.year += 1;
            }
        }
    }
    fn weekday(self) -> u32 {
        let y = self.year - u32::from(self.month < 3);
        let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][self.month as usize - 1];
        (y + y / 4 - y / 100 + y / 400 + shift + self.day) % 7
    }
}

fn valid_time(s: &str) -> Option<String> {
    if !s.is_ascii() || s.len() != 19 || s.as_bytes()[10] != b' ' {
        return None;
    }
    Date::parse(&s[..10])?;
    let mut time = s[11..].split(':');
    if time.next()?.parse::<u32>().ok()? > 23
        || time.next()?.parse::<u32>().ok()? > 59
        || time.next()?.parse::<u32>().ok()? > 59
        || time.next().is_some()
    {
        return None;
    }
    Some(s.into())
}

// A fixed-size bitmap for a cron field. Expanding ranges once avoids iterating
// minute-by-minute for rare schedules. Sunday may be specified as 0 or 7.
fn field(s: &str, min: u32, max: u32, names: &[&str]) -> Option<u64> {
    let parse = |v: &str| {
        v.parse::<u32>().ok().or_else(|| {
            names
                .iter()
                .position(|name| v.eq_ignore_ascii_case(name))
                .map(|i| i as u32 + min)
        })
    };
    let mut bits = 0u64;
    for part in s.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((left, right)) => (left, right.parse::<u32>().ok()?),
            None => (part, 1),
        };
        let (from, to) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (parse(a)?, parse(b)?)
        } else if !part.contains('/') {
            let n = parse(range)?;
            (n, n)
        } else {
            return None;
        };
        if from < min || from > to || to > max || step == 0 {
            return None;
        }
        for value in (from..=to).step_by(step as usize) {
            bits |= 1 << value;
        }
    }
    Some(bits)
}

fn next_cron(schedule: &str, clock: &str) -> Option<String> {
    valid_time(clock)?;
    if schedule.len() > 256 {
        return None;
    }
    let parts = schedule.split_ascii_whitespace().collect::<Vec<_>>();
    let [minutes, hours, days, months, weekdays] = parts.as_slice() else {
        return None;
    };
    let minutes = field(minutes, 0, 59, &[])?;
    let hours = field(hours, 0, 23, &[])?;
    let months = field(
        months,
        1,
        12,
        &[
            "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
        ],
    )?;
    let dom = if *days == "$" {
        0
    } else {
        field(days, 1, 31, &[])?
    };
    let dow = field(
        weekdays,
        0,
        7,
        &["sun", "mon", "tue", "wed", "thu", "fri", "sat"],
    )?;
    let dow = dow | ((dow >> 7) & 1);
    let mut date = Date::parse(&clock[..10])?;
    let hour = clock[11..13].parse::<u32>().ok()?;
    let minute = clock[14..16].parse::<u32>().ok()?;
    for offset in 0..=366 {
        let by_month = (*days == "$" && date.day == date.days()) || dom & (1 << date.day) != 0;
        let by_week = dow & (1 << date.weekday()) != 0;
        // Vixie cron combines restricted day-of-month and weekday via OR.
        let day_matches = if days.starts_with('*') || weekdays.starts_with('*') {
            by_month && by_week
        } else {
            by_month || by_week
        };
        if months & (1 << date.month) != 0 && day_matches {
            for h in 0..24 {
                if hours & (1 << h) == 0 || (offset == 0 && h < hour) {
                    continue;
                }
                let start = if offset == 0 && h == hour {
                    minute + 1
                } else {
                    0
                };
                let m = (minutes & (u64::MAX << start)).trailing_zeros();
                if m < 60 && date.year <= 9999 {
                    return Some(format!(
                        "{:04}-{:02}-{:02} {h:02}:{m:02}:00",
                        date.year, date.month, date.day
                    ));
                }
            }
        }
        date.advance();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_estimates_after_collection_in_scheduler_wall_time() {
        for (schedule, clock, expected) in [
            (
                "*/15 8-10 * * mon-fri",
                "2026-12-31 10:44:59",
                "2026-12-31 10:45:00",
            ),
            ("0 9 * * 1-5", "2026-12-31 10:45:00", "2027-01-01 09:00:00"),
            ("0 3 $ feb *", "2024-02-03 12:01:00", "2024-02-29 03:00:00"),
            ("1,15 2 1 * 7", "2026-12-26 23:59:59", "2026-12-27 02:01:00"),
            ("*/10 * * * *", "2026-12-31 23:59:59", "2027-01-01 00:00:00"),
            ("0 3 $ feb *", "2100-01-03 12:01:00", "2100-02-28 03:00:00"),
        ] {
            assert_eq!(
                next_cron(schedule, clock).as_deref(),
                Some(expected),
                "{schedule}"
            );
        }
        for unknown in [
            "*/0 * * * *",
            "60 * * * *",
            "4 seconds",
            "@reboot",
            "0 0 31 2 *",
            "* * * * 8",
            "0-9/0 1 * * *",
        ] {
            assert!(next_cron(unknown, "2026-01-01 00:00:00").is_none());
        }
        assert!(next_cron("* * * * *", "sem data").is_none());
    }

    fn set(rows: &[&str]) -> ResultSet {
        let mut set = ResultSet::default();
        for row in rows {
            set.rows.push(
                row.split('|')
                    .map(|v| (!v.is_empty()).then(|| v.to_owned()))
                    .collect(),
            );
        }
        set.columns = (0..set.rows[0].len()).map(|i| i.to_string()).collect();
        set
    }

    #[test]
    fn history_and_schedule_match_identity_and_never_predict_disabled_jobs() {
        let mut calendar = Calendar::default();
        let jobs = set(&[
            "42|backup|ops|prod|ACTIVE|2026-01-20 14:05:23|America/Sao_Paulo|0 2 * * *",
            "43|paused|ops|prod|PAUSED|2026-01-20 14:05:23|America/Sao_Paulo|0 2 * * *",
        ]);
        let runs = set(&[
            "42|70|ops|prod|failed|2026-01-20 02:00:00|America/Sao_Paulo|00:00:11",
            "42|71|ops|test|succeeded|2026-01-20 11:01:00|GMT|00:00:56",
        ]);
        calendar.collect(Report::Jobs, Engine::PostgreSql, &jobs, false);
        calendar.collect(Report::Runs, Engine::PostgreSql, &runs, true);
        let jobs = &calendar.jobs.as_ref().unwrap().events;
        let runs = &calendar.history.as_ref().unwrap().events;
        assert!(jobs[0].key == runs[0].key && jobs[0].key != runs[1].key);
        assert!(runs[0].failure && !runs[1].failure);
        assert_eq!(jobs[0].when.as_deref(), Some("2026-01-21 02:00:00"));
        assert!(jobs[1].when.is_none());
        for width in [315., 840.] {
            let ctx = egui::Context::default();
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Default::default(),
                        egui::vec2(width, 610.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    assert!(
                        calendar
                            .show(ui, Engine::PostgreSql, Report::Runs)
                            .is_none()
                    )
                },
            )
            .drop_without_applying_deltas();
        }
    }

    #[test]
    fn scheduler_reports_official_date_and_excludes_free_form_log_from_calendar() {
        let mut calendar = Calendar::default();
        calendar.collect(Report::Jobs,Engine::Oracle,&set(&[
            "DAILY|PLSQL_BLOCK|APP|DEFAULT|SCHEDULED|2026-05-23 15:30:00|UTC +00:00|FREQ=DAILY|0|||TRUE",
            "NIGHT|PLSQL_BLOCK|APP|DEFAULT|DISABLED|2026-05-23 16:00:00|UTC +00:00|FREQ=DAILY|1|||FALSE"
        ]),false);
        calendar.collect(Report::Runs,Engine::Oracle,&set(&[
            "DAILY|42|APP|1|FAILED|2026-05-23 03:00:00|UTC +00:00|00:00:03|942|req|log|cpu|step|sid|private details"
        ]),true);
        let jobs = &calendar.jobs.unwrap().events;
        assert_eq!(jobs[0].when.as_deref(), Some("2026-05-23 15:30:00"));
        assert!(jobs[1].when.is_none() && jobs[1].failure);
        let run = &calendar.history.unwrap().events[0];
        assert!(
            run.failure && run.details.contains("942") && !run.search.contains("private details")
        );
        assert!(jobs[0].key == run.key);
    }
}
