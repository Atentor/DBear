use super::{Center, Engine, Report, ReportView, Ui};
use Report::*;
use egui::RichText;
use egui::{ScrollArea, Sense, vec2};
use theme::Icon;
use ui::palette;

const GROUPS: &[(&str, &[Report])] = &[
    ("Monitoramento", &[Health, Top, Tx, Wait, Progress]),
    (
        "Objetos",
        &[
            Tables,
            Indexes,
            Structure,
            Constraints,
            Partitions,
            Dependencies,
            Code,
        ],
    ),
    (
        "Administração",
        &[
            Settings,
            Spfile,
            Roles,
            Grants,
            Access,
            DefaultAccess,
            Audit,
        ],
    ),
    ("Armazenamento", &[Space, Files, Backups, Replica, Slots]),
    ("Operação", &[Jobs, Runs, Inventory]),
    ("Oracle", &[Rac, Ash, Awr, Addm, SqlMonitor]),
];

pub(super) fn symbol(report: Report) -> Icon {
    match report {
        Health => Icon::Activity,
        Top => Icon::ChartColumn,
        Tx => Icon::Clock,
        Wait => Icon::History,
        Progress => Icon::ListChecks,
        Tables => Icon::Table2,
        Indexes => Icon::ListOrdered,
        Structure => Icon::Columns2,
        Constraints => Icon::KeyRound,
        Partitions => Icon::Layers,
        Dependencies => Icon::Network,
        Code => Icon::FileCode,
        Settings => Icon::SlidersHorizontal,
        Spfile => Icon::Settings2,
        Roles => Icon::Users,
        Grants => Icon::Link2,
        Access => Icon::Lock,
        DefaultAccess => Icon::Shield,
        Audit => Icon::ScanEye,
        Space => Icon::HardDrive,
        Files => Icon::FileBox,
        Backups => Icon::DatabaseBackup,
        Replica => Icon::Copy,
        Slots => Icon::Cable,
        Jobs => Icon::CalendarClock,
        Runs => Icon::ListChecks,
        Inventory => Icon::Server,
        Rac => Icon::Network,
        Ash | Awr | Addm | SqlMonitor => Icon::ChartColumn,
    }
}
pub(super) fn title(report: Report) -> &'static str {
    match report {
        Structure => "Colunas",
        Constraints => "Constraints",
        Dependencies => "Dependências",
        Code => "Código",
        Spfile => "Valores persistidos",
        Grants => "Associações",
        DefaultAccess => "Privilégios e políticas",
        Progress => "Progresso",
        Slots => "Retenção e transporte",
        Ash => "ASH",
        Awr => "AWR",
        Addm => "ADDM",
        SqlMonitor => "SQL Monitor",
        _ => report.title(),
    }
}
fn normalized(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|ch| match ch {
            'á' | 'ã' | 'â' | 'à' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' => 'u',
            'ç' => 'c',
            ch => ch,
        })
        .collect()
}
fn matches(report: Report, group: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let aliases = match report {
        Backups => "backup restore rman wal data pump binlog gtid",
        Slots => "binlog logs binários",
        Settings | Spfile => "variáveis persistidas mysql set persist",
        Replica => "replication réplicas canais",
        Tables => "table vacuum analyze manutenção estatísticas optimize check innodb",
        Indexes => "index reindex rebuild manutenção",
        Access => "grant revoke acesso",
        Roles => "users roles contas",
        Jobs | Runs => "jobs calendário scheduler cron eventos event",
        Wait => "locks bloqueios",
        Structure => "estrutura campos",
        Constraints => "restrições chaves fk pk",
        Code => "rotinas funções procedures views",
        _ => "",
    };
    let hay = normalized(&format!(
        "{} {} {group} {aliases}",
        report.title(),
        title(report)
    ));
    query.split_whitespace().all(|word| hay.contains(word))
}

fn item(ui: &mut Ui, report: Report, current: bool, pending: usize) -> egui::Response {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 27.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, current, report.title())
    });
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let paint = ui.painter();
    let hover = response.hovered() || response.has_focus();
    if current || hover {
        paint.rect_filled(rect, 4., if current { p.tint } else { p.hover });
    }
    let y = rect.center().y;
    if current {
        paint.rect_filled(
            egui::Rect::from_center_size(egui::pos2(rect.left() + 1.5, y), vec2(3., 16.)),
            2.,
            p.accent,
        );
    }
    let color = if current { p.accent } else { p.text };
    ui::glyph(
        ui,
        egui::pos2(rect.left() + 15., y),
        symbol(report),
        14.,
        if current { p.accent } else { p.muted },
    );
    let extra = if pending > 0 || report.restricted() {
        22.
    } else {
        0.
    };
    let caption = title(report);
    let rect_label = egui::Rect::from_min_max(
        rect.left_top() + vec2(29., 0.),
        rect.right_bottom() - vec2(extra, 0.),
    );
    let mut text = egui::text::LayoutJob::simple_singleline(
        caption.into(),
        if current {
            theme::bold(13.)
        } else {
            egui::FontId::proportional(13.)
        },
        color,
    );
    text.wrap.max_width = rect_label.width().max(0.);
    text.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(text);
    paint.galley(
        egui::pos2(rect_label.left(), y - galley.size().y * 0.5),
        galley,
        color,
    );
    if pending > 0 {
        paint.text(
            rect.right_center() - vec2(9., 0.),
            egui::Align2::CENTER_CENTER,
            pending.to_string(),
            theme::bold(12.),
            p.accent,
        );
    } else if report.restricted() {
        ui::glyph(
            ui,
            rect.right_center() - vec2(10., 0.),
            Icon::Lock,
            12.,
            p.muted,
        );
    }
    response.on_hover_text(if pending > 0 {
        format!("{} · {pending} comandos para revisar", report.title())
    } else {
        report.title().into()
    })
}

impl Center {
    pub(super) fn menu(&mut self, ui: &mut Ui, engine: Engine, height: f32) -> Option<Report> {
        let p = palette(ui);
        let mut chosen = None;
        ui.spacing_mut().item_spacing = vec2(4., 2.);
        let mut enter = false;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 31.).max(60.);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.browser.search)
                    .hint_text("Buscar relatório")
                    .desired_width(w),
            );
            enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if self.browser.search.is_empty() {
                ui.label(theme::icon(Icon::Search, 14., p.muted));
            } else if ui::tool(ui, Icon::X, "Limpar busca") {
                self.browser.search.clear();
                edit.request_focus();
            }
        });
        let query = normalized(self.browser.search.trim());
        let mut first = true;
        let available = Report::list(engine).collect::<Vec<_>>();
        let mut list = ScrollArea::vertical()
            .id_salt("report-list")
            .max_height((height - 34.).max(75.))
            .auto_shrink([false, false]);
        let query_key = ui.scope_id().with("query");
        if ui.data(|d| d.get_temp::<String>(query_key)).as_ref() != Some(&query) {
            ui.data_mut(|d| d.insert_temp(query_key, query.clone()));
            list = list.vertical_scroll_offset(0.);
        }
        list.show(ui, |ui| {
            for &(section, items) in GROUPS {
                if section == "Oracle" && engine != Engine::Oracle {
                    continue;
                }
                let mut header = true;
                for &report in items {
                    if !available.contains(&report) || !matches(report, section, &query) {
                        continue;
                    }
                    if header {
                        ui.add_space(if first { 7. } else { 12. });
                        ui.horizontal(|ui| {
                            ui.add_space(5.);
                            ui.label(
                                RichText::new(section.to_uppercase())
                                    .font(theme::bold(11.))
                                    .color(p.muted),
                            );
                        });
                        ui.add_space(1.);
                        header = false;
                    }
                    let pending = if report == self.report {
                        self.actions.pending()
                    } else {
                        self.browser.pending(report)
                    };
                    let response = item(ui, report, self.report == report, pending);
                    if self.browser.reveal && report == self.report {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() || (first && enter) {
                        chosen = Some(report);
                    }
                    first = false;
                }
            }
            if first {
                ui.add_space(12.);
                ui.colored_label(p.muted, "Nenhum relatório encontrado.");
            }
        });
        self.browser.reveal = false;
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_destination_for_each_report() {
        for engine in Engine::ALL {
            let links = GROUPS
                .iter()
                .filter(|(section, _)| engine == Engine::Oracle || *section != "Oracle")
                .flat_map(|(_, items)| items.iter().copied())
                .collect::<Vec<_>>();
            assert_eq!(links.len(), Report::list(engine).count());
            for report in Report::list(engine) {
                assert_eq!(links.iter().filter(|r| **r == report).count(), 1);
            }
        }
        assert!(matches(Indexes, "Objetos", "indices"));
        assert!(matches(Tables, "Objetos", "vacuum"));
        assert!(matches(Backups, "Armazenamento", "backup"));
    }
}
