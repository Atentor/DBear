use super::*;
use std::{fmt::Write as _, io::Write as _};

impl Diagram {
    pub(crate) fn query(&self, spec: &explorer::ObjectSpec) -> String {
        let Some(seeds) = self.levels.last() else {
            return query_for(spec);
        };
        let oid = spec.diagram.expect("diagram root");
        match spec.engine() {
            database::Engine::PostgreSql => {
                let ids = seeds
                    .iter()
                    .map(|n| format!("{n}::oid"))
                    .collect::<Vec<_>>()
                    .join(",");
                postgres_query(oid, &ids)
            }
            database::Engine::MySql => mysql_query(
                spec,
                &seeds
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            database::Engine::SqlServer => mssql_query(
                spec,
                &seeds
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            database::Engine::Oracle => {
                let ids = seeds
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                if spec.oracle_legacy() {
                    legacy_query(&ids)
                } else {
                    oracle_query(oid, &ids)
                }
            }
        }
    }

    pub(super) fn tools(&mut self, ui: &mut Ui, graph: &Graph<'_>) {
        ui.horizontal_wrapped(|ui|{
            if ui.add_enabled(!self.levels.is_empty(),egui::Button::new("−")).on_hover_text("Recolher um nível").clicked() {
                self.levels.pop();
                self.reload=true;
            }
            ui.label(format!("Nível {}",self.levels.len()+1));
            let can_expand=!self.partial && graph.tables.len()>self.levels.last().map_or(1,Vec::len)
                && graph.tables.len()<=128 && self.levels.len()<5;
            if ui.add_enabled(can_expand,egui::Button::new("+")).on_hover_text("Buscar o próximo nível de chaves estrangeiras")
                .on_disabled_hover_text("Expansão limitada a 6 níveis e 128 tabelas de origem, com leitura completa e novos vizinhos.").clicked() {
                self.levels.push(graph.tables.iter().filter_map(|t|t.oid.parse::<u32>().ok()).collect());
                self.reload=true;
            }
            if ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(145.).hint_text("Tabela, coluna ou FK")).changed(){self.view=None;}
            if ui.button("Reorganizar").on_hover_text("Restaurar posições automáticas. As posições manuais são recuperadas com a aba.").clicked() {
                self.offsets.clear();
                self.view=None;
            }
            if self.partial {ui.colored_label(palette(ui).warning,"Leitura parcial");}
            if let Some(msg)=&self.message {ui.colored_label(palette(ui).danger,msg);}
        });
        if self.reload {
            self.view = None;
        }
    }
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

impl Graph<'_> {
    pub(super) fn filter(&mut self, filter: &str) {
        let needle = filter.trim().to_lowercase();
        if needle.is_empty() {
            return;
        }
        let mut keep = HashSet::from([0usize]);
        for link in &self.links {
            if link.name.to_lowercase().contains(&needle) {
                keep.extend([link.from.table, link.to.table]);
            }
        }
        let mut indices = HashMap::new();
        let mut i = 0;
        self.tables.retain(|table| {
            let index = i;
            i += 1;
            if keep.contains(&index)
                || table.title.to_lowercase().contains(&needle)
                || table
                    .columns
                    .iter()
                    .any(|c| c.name.to_lowercase().contains(&needle))
            {
                indices.insert(index, indices.len());
                true
            } else {
                false
            }
        });
        self.links.retain_mut(|link| {
            let (Some(&src), Some(&dst)) =
                (indices.get(&link.from.table), indices.get(&link.to.table))
            else {
                return false;
            };
            link.from.table = src;
            link.to.table = dst;
            true
        });
    }

    fn svg(&self, bounds: Rect) -> String {
        let mut output = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {} {}" font-family="Segoe UI, sans-serif" font-size="12">
<defs><marker id="fk" markerWidth="8" markerHeight="8" refX="7" refY="3" orient="auto"><path d="M0 0L7 3L0 6Z" fill="#27689a"/></marker></defs>"##,
            bounds.left(),
            bounds.top(),
            bounds.width(),
            bounds.height()
        );
        for link in &self.links {
            let src = self.tables[link.from.table].rect;
            let dst = self.tables[link.to.table].rect;
            let (x1, x2, mid) = if src == dst {
                (src.right(), dst.right(), src.right() + 26.)
            } else if src.left() < dst.left() {
                (src.right(), dst.left(), (src.right() + dst.left()) / 2.)
            } else {
                (src.left(), dst.right(), (src.left() + dst.right()) / 2.)
            };
            let y1 = src.top() + HEADER + ROW * (link.from.row as f32 + 0.5);
            let y2 = dst.top() + HEADER + ROW * (link.to.row as f32 + 0.5);
            let _ = writeln!(
                output,
                r##"<path d="M{x1} {y1} H{mid} V{y2} H{x2}" fill="none" stroke="#27689a" stroke-width="1.5" marker-end="url(#fk)"><title>{}</title></path>"##,
                escape(link.name)
            );
        }
        for table in &self.tables {
            let _ = writeln!(
                output,
                r##"<g transform="translate({} {})"><rect width="{WIDTH}" height="{}" rx="5" fill="white" stroke="#788ca3"/><rect x="1" y="1" width="262" height="30" rx="4" fill="#e8f2ff"/><text x="8" y="21" font-weight="bold">{}</text>"##,
                table.rect.left(),
                table.rect.top(),
                table.rect.height(),
                escape(&table.title)
            );
            for (i, col) in table.columns.iter().enumerate() {
                let y = HEADER + i as f32 * ROW + 16.;
                let marker = match (col.pk, col.fk) {
                    (true, true) => "PK FK",
                    (true, _) => "PK",
                    (_, true) => "FK",
                    _ => "",
                };
                let _ = writeln!(
                    output,
                    r##"<text x="7" y="{y}" fill="#27689a">{marker}</text><text x="45" y="{y}">{}</text><text x="255" y="{y}" fill="#455d74" text-anchor="end">{}</text>"##,
                    escape(col.name),
                    escape(col.ty)
                );
            }
            output.push_str("</g>\n");
        }
        output.push_str("</svg>");
        output
    }

    pub(super) fn save_svg(&self, bounds: Rect) -> std::io::Result<()> {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Exportar diagrama SVG")
            .add_filter("Diagrama SVG", &["svg"])
            .set_file_name("diagrama.svg")
            .save_file()
        {
            let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(self.svg(bounds).as_bytes())?;
            file.as_file().sync_all()?;
            file.persist(path)?;
        }
        Ok(())
    }
}

#[test]
fn filters_preserve_root_edges_and_escape_svg() {
    let mut set = ResultSet::default();
    for line in [
        "1|a|a<b|1|x|int|t|||",
        "2|a|hidden|1|y|int|t|||",
        "3|a|child|1|y|text|f|1|1|a&b",
    ] {
        set.rows.push(
            line.split('|')
                .map(|v| (!v.is_empty()).then(|| v.into()))
                .collect(),
        );
    }
    let mut graph = Graph::read(&set);
    graph.filter("a&b");
    assert_eq!(graph.tables.len(), 2);
    assert_eq!(graph.links[0].from.table, 1);
    let size = graph.layout();
    let svg = graph.svg(Rect::from_min_size(egui::Pos2::ZERO, size));
    assert!(svg.contains("a&lt;b") && svg.contains("a&amp;b") && !svg.contains("hidden"));
}
