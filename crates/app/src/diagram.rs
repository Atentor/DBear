use database::{Catalog, ObjectKind, ResultSet};
use egui::{
    Color32, FontId, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};
use std::collections::{HashMap, HashSet};
use theme::{Icon, bold};
use ui::{glyph, palette, tool};
#[path = "diagram/tools.rs"]
mod tools;

pub(crate) fn query_for(spec: &explorer::ObjectSpec) -> String {
    let oid = spec.diagram.expect("relation with a diagram");
    match spec.engine() {
        database::Engine::PostgreSql => query(oid),
        database::Engine::MySql => mysql_query(spec, &oid.to_string()),
        database::Engine::SqlServer => mssql_query(spec, &oid.to_string()),
        database::Engine::Oracle if spec.oracle_legacy() => legacy_query(&oid.to_string()),
        database::Engine::Oracle => oracle_query(oid, &oid.to_string()),
    }
}

// SQL Server stores the exact column pairs, including composite keys. Keep
// both endpoints in the workspace even when another schema references it.
fn mssql_query(spec: &explorer::ObjectSpec, seeds: &str) -> String {
    let root = spec.diagram.expect("diagram root");
    let schema = database::mssql_sql::literal(spec.owner().expect("table owner"));
    format!(
        r#"WITH links AS (
    SELECT x.parent_object_id AS src,x.parent_column_id AS src_col,
           x.referenced_object_id AS dst,x.referenced_column_id AS dst_col,f.name AS fk_name
    FROM sys.foreign_key_columns x JOIN sys.foreign_keys f ON f.object_id=x.constraint_object_id
    WHERE (x.parent_object_id IN ({seeds}) OR x.referenced_object_id IN ({seeds}))
      AND OBJECT_SCHEMA_NAME(x.parent_object_id)={schema}
      AND OBJECT_SCHEMA_NAME(x.referenced_object_id)={schema}
), nodes AS (
    SELECT {root} AS id UNION SELECT src FROM links UNION SELECT dst FROM links
)
SELECT t.object_id,SCHEMA_NAME(t.schema_id) AS owner_name,t.name,c.column_id,c.name,TYPE_NAME(c.user_type_id) AS type_name,
    CASE WHEN EXISTS (
        SELECT 1 FROM sys.indexes i JOIN sys.index_columns k ON i.object_id=k.object_id AND i.index_id=k.index_id
        WHERE i.is_primary_key=1 AND k.object_id=c.object_id AND k.column_id=c.column_id AND k.key_ordinal>0
    ) THEN N't' ELSE N'f' END AS is_pk,
    l.dst,l.dst_col,l.fk_name
FROM nodes n JOIN sys.tables t ON t.object_id=n.id
JOIN sys.columns c ON c.object_id=t.object_id
LEFT JOIN links l ON l.src=t.object_id AND l.src_col=c.column_id
WHERE t.schema_id=SCHEMA_ID({schema})
ORDER BY CASE WHEN t.object_id={root} THEN 0 ELSE 1 END,t.name,c.column_id,l.fk_name"#
    )
}

// KEY_COLUMN_USAGE already pairs each referencing and referenced column.
// Each seed is a UI navigation id, scoped to the original database.
fn mysql_query(spec: &explorer::ObjectSpec, seeds: &str) -> String {
    let schema = database::mysql_sql::literal(spec.owner().expect("MySQL table owner"));
    let root = spec.diagram.expect("diagram root");
    let fk = format!(
        r#"SELECT table_name AS src, column_name AS src_col, referenced_table_name AS dst,
           referenced_column_name AS dst_col, constraint_name AS fk_name
    FROM information_schema.key_column_usage
    WHERE table_schema={schema} AND referenced_table_schema={schema}
      AND (CRC32(CONCAT(table_schema,CHAR(0),table_name)) IN ({seeds})
           OR CRC32(CONCAT(referenced_table_schema,CHAR(0),referenced_table_name)) IN ({seeds}))"#
    );
    // 5.7 accepts derived tables, but not WITH.
    let (prefix, links) = if spec.mysql_version() >= 80000 {
        (format!("WITH fk AS ({fk})\n"), "fk".to_owned())
    } else {
        (String::new(), format!("({fk})"))
    };
    format!(
        r#"{prefix}SELECT CRC32(CONCAT(c.table_schema,CHAR(0),c.table_name)) AS id, c.table_schema, c.table_name,
       c.column_name AS column_key, c.column_name, c.column_type, IF(c.column_key='PRI','t','f') AS is_pk,
       CRC32(CONCAT(c.table_schema,CHAR(0),fk.dst)) AS dst_id, fk.dst_col, fk.fk_name
FROM (
    SELECT table_name AS name FROM information_schema.tables
    WHERE table_schema={schema} AND CRC32(CONCAT(table_schema,CHAR(0),table_name))={root}
    UNION SELECT src FROM {links} f1 UNION SELECT dst FROM {links} f2
) r JOIN information_schema.columns c ON c.table_schema={schema} AND c.table_name=r.name
LEFT JOIN {links} fk ON fk.src=c.table_name AND fk.src_col=c.column_name
ORDER BY id <> {root}, c.table_name, c.ordinal_position, fk.fk_name"#
    )
}

// 10g/11g expand repeated joins to the dictionary views very aggressively.
// Fetch only the links and reuse the relation metadata already in the catalog.
fn legacy_query(seeds: &str) -> String {
    format!(
        r#"WITH root_object AS (
    SELECT /*+ materialize */ owner, object_name FROM sys.all_objects WHERE object_id IN ({seeds}) AND subobject_name IS NULL AND object_type='TABLE'
), edges AS (
    SELECT /*+ materialize */ DISTINCT f.owner, f.table_name, f.constraint_name, p.owner AS other_owner, p.table_name AS other_table, p.constraint_name AS other_key
    FROM sys.all_constraints f JOIN sys.all_constraints p ON p.owner = f.r_owner AND p.constraint_name = f.r_constraint_name
    CROSS JOIN root_object r
    WHERE f.constraint_type = 'R' AND ((f.owner = r.owner AND f.table_name = r.object_name)
          OR (p.owner = r.owner AND p.table_name = r.object_name))
), fields AS (
    SELECT /*+ materialize */ k.owner, k.constraint_name, k.column_name, k.position
    FROM sys.all_cons_columns k
    WHERE (k.owner, k.constraint_name) IN (SELECT owner, constraint_name FROM edges UNION SELECT other_owner, other_key FROM edges)
)
SELECT e.owner, e.table_name, sc.column_name AS source_column, e.other_owner, e.other_table, dc.column_name AS target_column, e.constraint_name
FROM edges e
JOIN fields sc ON sc.owner = e.owner AND sc.constraint_name = e.constraint_name
JOIN fields dc ON dc.owner = e.other_owner AND dc.constraint_name = e.other_key AND dc.position = sc.position
ORDER BY e.owner, e.table_name, e.constraint_name, sc.position"#
    )
}

/// Fetch the tables named by the diagram edges, one missing branch at a time.
pub(crate) fn legacy_scope(edges: &ResultSet, catalog: &Catalog) -> Option<database::CatalogScope> {
    use database::CatalogScope;
    let mut related = HashMap::<&str, HashSet<&str>>::new();
    for row in &edges.rows {
        if let [Some(owner), Some(table), _, Some(other), Some(target), _, _] = row.as_slice() {
            related.entry(owner).or_default().insert(table);
            related.entry(other).or_default().insert(target);
        }
    }
    for schema in &catalog.schemas {
        let Some(tables) = related.get(schema.name.as_str()) else {
            continue;
        };
        let group = CatalogScope::Group(schema.name.clone(), ObjectKind::Table);
        if !catalog.loaded(&group) {
            return Some(group);
        }
        for obj in &schema.objects {
            if obj.kind == ObjectKind::Table && tables.contains(obj.name.as_str()) {
                let scope =
                    CatalogScope::Object(schema.name.clone(), obj.kind, obj.oid, obj.name.clone());
                if !catalog.loaded(&scope) {
                    return Some(scope);
                }
            }
        }
    }
    None
}

pub(crate) fn legacy_rows(edges: &ResultSet, catalog: &Catalog, root: u32) -> ResultSet {
    let mut related = HashSet::new();
    let mut links = HashMap::new();
    for row in &edges.rows {
        let [
            Some(owner),
            Some(table),
            Some(column),
            Some(other),
            Some(target),
            Some(field),
            Some(fk),
        ] = row.as_slice()
        else {
            continue;
        };
        let source = (owner, table);
        let destination = (other, target);
        related.extend([source, destination]);
        links
            .entry((source, column))
            .or_insert_with(Vec::new)
            .push((destination, field, fk));
    }
    let mut relations = Vec::new();
    let mut ids = HashMap::new();
    for schema in &catalog.schemas {
        for object in &schema.objects {
            let key = (&schema.name, &object.name);
            if object.oid == root || (object.kind == ObjectKind::Table && related.contains(&key)) {
                relations.push((key, object));
                ids.insert(key, object.oid.to_string());
            }
        }
    }
    relations.sort_by_key(|(_, obj)| obj.oid != root);
    let mut set = ResultSet::default();
    for (key, object) in relations {
        let row = || {
            vec![
                Some(object.oid.to_string()),
                Some(key.0.clone()),
                Some(key.1.clone()),
            ]
        };
        if object.columns.is_empty() {
            let mut empty = row();
            empty.resize(10, None);
            set.rows.push(empty);
        }
        for column in &object.columns {
            let mut values = row();
            values.extend([
                Some(column.name.clone()),
                Some(column.name.clone()),
                Some(column.data_type.clone()),
                Some(if column.primary_key { "t" } else { "f" }.into()),
            ]);
            if let Some(targets) = links.get(&(key, &column.name)) {
                for &(destination, field, fk) in targets {
                    let mut linked = values.clone();
                    linked.extend([
                        ids.get(&destination).cloned(),
                        Some(field.clone()),
                        Some(fk.clone()),
                    ]);
                    set.rows.push(linked);
                }
            } else {
                values.resize(10, None);
                set.rows.push(values);
            }
        }
    }
    set
}

// Keep the graph renderer independent of the dictionary. Oracle foreign keys
// point to a named constraint, and its columns are paired by POSITION.
fn oracle_query(oid: u32, seeds: &str) -> String {
    format!(
        r#"WITH root_object AS (
    SELECT owner, object_name FROM all_objects WHERE object_id IN ({seeds}) AND subobject_name IS NULL AND object_type='TABLE'
), edges AS (
    SELECT DISTINCT c.owner src_owner, c.table_name src_table, c.constraint_name fk_name,
           p.owner dst_owner, p.table_name dst_table, p.constraint_name pk_name
    FROM all_constraints c
    JOIN all_constraints p ON p.owner = c.r_owner AND p.constraint_name = c.r_constraint_name
    JOIN root_object r ON (r.owner = c.owner AND r.object_name = c.table_name)
                       OR (r.owner = p.owner AND r.object_name = p.table_name)
    WHERE c.constraint_type = 'R'
), relations AS (
    SELECT {oid} id FROM dual
    UNION
    SELECT o.object_id FROM all_objects o JOIN edges e
      ON (o.owner = e.src_owner AND o.object_name = e.src_table)
      OR (o.owner = e.dst_owner AND o.object_name = e.dst_table)
    WHERE o.object_type = 'TABLE' AND o.subobject_name IS NULL
), links AS (
    SELECT e.src_owner, e.src_table, sc.column_name src_column, d.object_id dst,
           dc.column_name dst_column, e.fk_name
    FROM edges e
    JOIN all_cons_columns sc ON sc.owner = e.src_owner AND sc.constraint_name = e.fk_name
    JOIN all_cons_columns dc ON dc.owner = e.dst_owner AND dc.constraint_name = e.pk_name AND dc.position = sc.position
    JOIN all_objects d ON d.owner = e.dst_owner AND d.object_name = e.dst_table AND d.object_type = 'TABLE' AND d.subobject_name IS NULL
)
SELECT o.object_id, o.owner, o.object_name, a.column_name AS column_key, a.column_name, a.data_type,
       CASE WHEN EXISTS (SELECT 1 FROM all_constraints pk JOIN all_cons_columns k ON k.owner = pk.owner AND k.constraint_name = pk.constraint_name
              WHERE pk.constraint_type = 'P' AND pk.owner = o.owner AND pk.table_name = o.object_name AND k.column_name = a.column_name)
            THEN 't' ELSE 'f' END AS is_pk,
       l.dst, l.dst_column, l.fk_name
FROM relations r JOIN all_objects o ON o.object_id = r.id
LEFT JOIN all_tab_columns a ON a.owner = o.owner AND a.table_name = o.object_name
LEFT JOIN links l ON l.src_owner = o.owner AND l.src_table = o.object_name AND l.src_column = a.column_name
ORDER BY CASE WHEN o.object_id = {oid} THEN 0 ELSE 1 END, o.owner, o.object_name, a.column_id, l.fk_name"#
    )
}

/// Match both ends of a composite key by position. Keep the selected relation
/// first, including when there are no foreign keys or even no columns.
pub(crate) fn query(oid: u32) -> String {
    postgres_query(oid, &format!("{oid}::oid"))
}

fn postgres_query(oid: u32, seeds: &str) -> String {
    format!(
        r#"WITH fk AS (
    SELECT k.oid, k.conname, k.conrelid AS src, k.conkey[i] AS src_col,
           k.confrelid AS dst, k.confkey[i] AS dst_col
    FROM pg_catalog.pg_constraint k
    CROSS JOIN LATERAL pg_catalog.generate_subscripts(k.conkey, 1) AS s(i)
    WHERE k.contype = 'f' AND (k.conrelid IN ({seeds}) OR k.confrelid IN ({seeds}))
), relations AS (
    SELECT {oid}::oid AS id UNION SELECT src FROM fk UNION SELECT dst FROM fk
)
SELECT c.oid, n.nspname, c.relname, a.attnum, a.attname,
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS type_name,
       EXISTS (SELECT FROM pg_catalog.pg_constraint pk
               WHERE pk.conrelid = c.oid AND pk.contype = 'p'
                 AND a.attnum = ANY(pk.conkey)) AS is_pk,
       fk.dst, fk.dst_col, fk.conname
FROM relations r
JOIN pg_catalog.pg_class c ON c.oid = r.id
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_attribute a
  ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
LEFT JOIN fk ON fk.src = c.oid AND fk.src_col = a.attnum
WHERE c.oid = {oid}::oid OR pg_catalog.has_schema_privilege(n.oid, 'USAGE')
ORDER BY c.oid <> {oid}::oid, n.nspname, c.relname, a.attnum, fk.oid"#
    )
}

const WIDTH: f32 = 264.;
const HEADER: f32 = 32.;
const ROW: f32 = 23.;
const GAP: f32 = 98.;

struct Column<'a> {
    name: &'a str,
    ty: &'a str,
    pk: bool,
    fk: bool,
}

struct Table<'a> {
    oid: &'a str,
    title: String,
    columns: Vec<Column<'a>>,
    lane: usize,
    rect: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Port {
    table: usize,
    row: usize,
}

struct Link<'a> {
    from: Port,
    to: Port,
    name: &'a str,
}

#[derive(Default)]
struct Graph<'a> {
    tables: Vec<Table<'a>>,
    links: Vec<Link<'a>>,
}

impl<'a> Graph<'a> {
    fn read(set: &'a ResultSet) -> Self {
        let mut graph = Self::default();
        let mut ports = HashMap::new();
        let mut pending = Vec::new();
        let mut last = None;
        for row in &set.rows {
            let [
                Some(oid),
                Some(schema),
                Some(name),
                num,
                field,
                ty,
                pk,
                dst,
                col,
                fk,
            ] = row.as_slice()
            else {
                continue;
            };
            if last != Some(oid) {
                let lane = if graph.tables.is_empty() { 1 } else { 2 };
                graph.tables.push(Table {
                    oid,
                    title: format!("{schema}.{name}"),
                    columns: Vec::new(),
                    lane,
                    rect: Rect::NOTHING,
                });
                last = Some(oid);
            }
            let (Some(num), Some(field), Some(ty)) = (num, field, ty) else {
                continue;
            };
            let table = graph.tables.len() - 1;
            let columns = &mut graph.tables[table].columns;
            let from = *ports.entry((oid, num)).or_insert_with(|| {
                columns.push(Column {
                    name: field,
                    ty,
                    pk: matches!(pk.as_deref(), Some("t" | "true")),
                    fk: fk.is_some(),
                });
                Port {
                    table,
                    row: columns.len() - 1,
                }
            });
            if let (Some(dst), Some(col), Some(name)) = (dst, col, fk) {
                pending.push((from, (dst, col), name));
            }
        }
        for (from, key, name) in pending {
            if let Some(&to) = ports.get(&key) {
                if from.table != 0 {
                    graph.tables[from.table].lane = 0;
                }
                graph.links.push(Link { from, to, name });
            }
        }
        graph
    }

    // Referencing tables sit to the left and referenced tables to the right.
    // Leave the space between lanes free for connectors.
    fn layout(&mut self) -> Vec2 {
        let mut heights = [0_f32; 3];
        for t in &mut self.tables {
            let h = HEADER + ROW * t.columns.len().max(1) as f32 + 4.;
            t.rect = Rect::from_min_size(pos2(0., heights[t.lane]), vec2(WIDTH, h));
            heights[t.lane] += h + 24.;
        }
        let height = heights.into_iter().fold(0_f32, f32::max);
        let mut x = 20.;
        for (lane, h) in heights.into_iter().enumerate() {
            if h > 0. {
                let offset = vec2(x, 12. + (height - h) / 2.);
                for t in self.tables.iter_mut().filter(|t| t.lane == lane) {
                    t.rect = t.rect.translate(offset);
                }
                x += WIDTH + GAP;
            }
        }
        let has_loop = self.links.iter().any(|k| k.from.table == k.to.table);
        vec2(x - GAP + if has_loop { 58. } else { 20. }, height + 24.)
    }

    fn draw(&self, ui: &mut Ui, offsets: &mut Positions) -> Option<u32> {
        let p = palette(ui);
        let mut hovered = None;
        let mut open = None;
        for (i, t) in self.tables.iter().enumerate() {
            let rect = t.rect;
            let header = Rect::from_min_size(rect.min, vec2(WIDTH, HEADER));
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let accent = if i == 0 { p.accent } else { p.text };
            let paint = ui.painter();
            paint.rect_filled(rect, 6, p.surface);
            paint.rect_filled(header, 5, if i == 0 { p.tint } else { p.subtle });
            ui::hline(ui, header);
            glyph(
                ui,
                header.left_center() + vec2(16., 0.),
                Icon::Table2,
                15.,
                accent,
            );
            label(ui, header, &t.title, bold(14.), accent, false);
            let header_response = ui
                .interact(
                    header,
                    ui.make_persistent_id(("entity", t.oid)),
                    Sense::click_and_drag(),
                )
                .on_hover_text(format!(
                    "{}\nArraste para posicionar. Duplo clique para abrir a tabela.",
                    t.title
                ));
            if header_response.dragged() {
                let delta = header_response.drag_delta();
                let entry = offsets.entry(t.oid.to_owned()).or_default();
                entry[0] = (entry[0] + delta.x.round() as i32).clamp(-100000, 100000);
                entry[1] = (entry[1] + delta.y.round() as i32).clamp(-100000, 100000);
            }
            if header_response.double_clicked() {
                open = t.oid.parse().ok();
            }
            if t.columns.is_empty() {
                ui::text(
                    ui,
                    header.left_bottom() + vec2(12., ROW / 2.),
                    "Sem colunas",
                    FontId::proportional(13.),
                    p.muted,
                );
            }
            for (j, col) in t.columns.iter().enumerate() {
                let row = Rect::from_min_size(
                    header.left_bottom() + vec2(0., ROW * j as f32),
                    vec2(WIDTH, ROW),
                );
                if !ui.is_rect_visible(row) {
                    continue;
                }
                let port = Port { table: i, row: j };
                let response = ui.interact(
                    row,
                    ui.make_persistent_id(("attribute", i, j)),
                    Sense::hover(),
                );
                if response.hovered() {
                    hovered = Some(port);
                    paint.rect_filled(row.shrink(1.), 3, p.hover);
                }
                response.on_hover_ui(|ui| {
                    ui.label(format!("{}.{}  ·  {}", t.title, col.name, col.ty));
                    if col.pk {
                        ui.label("Chave primária");
                    }
                    for k in self.links.iter().filter(|k| k.from == port || k.to == port) {
                        let endpoint = |a: Port| {
                            let t = &self.tables[a.table];
                            format!("{}.{}", t.title, t.columns[a.row].name)
                        };
                        ui.colored_label(p.accent, k.name);
                        ui.label(format!("{} → {}", endpoint(k.from), endpoint(k.to)));
                    }
                });
                let (icon, color) = if col.pk {
                    (Icon::KeyRound, p.warning)
                } else if col.fk {
                    (Icon::Link2, p.accent)
                } else {
                    (Icon::Columns2, p.muted)
                };
                glyph(ui, row.left_center() + vec2(16., 0.), icon, 13., color);
                let mut field = row;
                field.set_right(row.right() - 106.);
                label(
                    ui,
                    field,
                    col.name,
                    FontId::proportional(13.),
                    p.text,
                    false,
                );
                label(ui, row, col.ty, FontId::proportional(12.), p.muted, true);
            }
            let border = if i == 0 { p.accent } else { p.line };
            paint.rect_stroke(rect, 6, Stroke::new(1., border), StrokeKind::Inside);
        }
        for (index, k) in self.links.iter().enumerate() {
            let active = hovered == Some(k.from) || hovered == Some(k.to);
            let stroke = if active {
                Stroke::new(2.5, p.accent)
            } else {
                Stroke::new(1.5, p.accent.gamma_multiply(0.74))
            };
            let a = self.tables[k.from.table].rect;
            let b = self.tables[k.to.table].rect;
            let dir = if a.left() <= b.left() { 1. } else { -1. };
            let y = |t: Rect, row: usize| t.top() + HEADER + ROW * (row as f32 + 0.5);
            let mut start = pos2(a.center().x + dir * WIDTH / 2., y(a, k.from.row));
            let mut end = pos2(b.center().x - dir * WIDTH / 2., y(b, k.to.row));
            let spread = (index + 1) as f32 / (self.links.len() + 1) as f32;
            let bend = if k.from.table == k.to.table {
                end.x = start.x;
                if k.from == k.to {
                    start.y += 5.;
                    end.y -= 5.;
                }
                start.x + 24. + spread * 18.
            } else {
                start.x.min(end.x) + 27. + spread * (GAP - 54.)
            };
            let arrow = vec2((end.x - bend).signum() * 20., 0.);
            let paint = ui.painter();
            paint.circle_filled(start, 3., stroke.color);
            paint.add(egui::Shape::line(
                vec![start, pos2(bend, start.y), pos2(bend, end.y), end - arrow],
                stroke,
            ));
            paint.arrow(end - arrow, arrow, stroke);
        }
        open
    }
}

fn label(ui: &Ui, row: Rect, value: &str, font: FontId, color: Color32, right: bool) {
    let mut job = LayoutJob::simple_singleline(value.into(), font, color);
    let max_width = if right { 98. } else { row.width() - 39. };
    job.wrap = TextWrapping::truncate_at_width(max_width);
    let text = ui.painter().layout_job(job);
    let x = if right {
        row.right() - 10. - text.size().x
    } else {
        row.left() + 30.
    };
    let y = row.center().y - text.size().y / 2.;
    ui.painter().galley(pos2(x, y), text, color);
}

pub(crate) type Positions = std::collections::BTreeMap<String, [i32; 2]>;

#[derive(Default)]
pub(crate) struct Diagram {
    view: Option<Rect>,
    pub(crate) offsets: Positions,
    levels: Vec<Vec<u32>>,
    pub(crate) reload: bool,
    pub(crate) partial: bool,
    filter: String,
    message: Option<String>,
}

impl Diagram {
    pub(crate) fn show(&mut self, ui: &mut Ui, set: &ResultSet) -> Option<u32> {
        let p = palette(ui);
        let mut graph = Graph::read(set);
        if graph.tables.is_empty() {
            ui.colored_label(p.muted, "Tabela indisponível. Atualize o catálogo.");
            return None;
        }
        self.tools(ui, &graph);
        graph.filter(&self.filter);
        graph.layout();
        for t in &mut graph.tables {
            if let Some([x, y]) = self.offsets.get(t.oid) {
                t.rect = t.rect.translate(vec2(*x as f32, *y as f32));
            }
        }
        let bounds = graph
            .tables
            .iter()
            .fold(Rect::NOTHING, |r, t| r.union(t.rect))
            .expand(34.);
        let size = bounds.size();
        let mut viewport = ui.available_size();
        viewport.y -= 32. + ui.spacing().item_spacing.y;
        if viewport.min_elem() <= 0. {
            return None;
        }
        let fit = (viewport / size).min_elem().min(1.);
        let center = bounds.center();
        let view = self
            .view
            .get_or_insert_with(|| Rect::from_center_size(center, viewport / fit));
        let zoom = (viewport / view.size()).min_elem().clamp(fit.min(0.4), 2.);
        ui::bar(ui, 32., 6., p.subtle, |ui| {
            if tool(ui, Icon::ZoomOut, "Reduzir") {
                *view = Rect::from_center_size(view.center(), viewport / (zoom / 1.2));
            }
            ui.label(format!("{:.0}%", zoom * 100.));
            if tool(ui, Icon::ZoomIn, "Ampliar") {
                *view = Rect::from_center_size(view.center(), viewport / (zoom * 1.2));
            }
            if tool(ui, Icon::Focus, "Ajustar à janela") {
                *view = Rect::from_center_size(center, viewport / fit);
            }
            if tool(ui, Icon::Download, "Exportar diagrama filtrado em SVG") {
                self.message = graph.save_svg(bounds).err().map(|e| e.to_string());
            }
            ui::spacer(ui);
            let summary = if graph.links.is_empty() {
                "Sem chaves estrangeiras".to_owned()
            } else if graph.tables.len() == 1 {
                "Autorreferência".to_owned()
            } else {
                format!("{} tabelas", graph.tables.len())
            };
            ui.colored_label(p.muted, summary);
            if ui.available_width() > 270. {
                ui::spacer(ui);
                ui.colored_label(p.muted, "Arraste para mover e use a roda para ampliar");
            }
        });
        ui.painter()
            .rect_filled(ui.available_rect_before_wrap(), 0, p.bg);
        egui::Scene::new()
            .zoom_range(fit.min(0.4)..=2.)
            .scroll_zooms(true)
            .show(ui, view, |ui| graph.draw(ui, &mut self.offsets))
            .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(rows: &[&str]) -> ResultSet {
        ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: Vec::new(),
            rows: rows
                .iter()
                .map(|row| {
                    row.split('|')
                        .map(|v| (!v.is_empty()).then(|| v.to_owned()))
                        .collect()
                })
                .collect(),
        }
    }

    #[test]
    fn maps_keys_by_relation_and_attribute_number_even_with_dropped_columns() {
        let set = rows(&[
            "1|a|item|1|id|integer|t|||",
            "1|a|item|3|parent|integer|f|1|1|parent_fk",
            "1|a|item|3|parent|integer|f|2|4|other_fk",
            "2|b|item|4|id|integer|t|||",
            "3|a|child|1|ref|integer|f|1|1|ref_fk",
        ]);
        let mut graph = Graph::read(&set);
        graph.layout();
        let root = &graph.tables[0];
        assert_eq!(root.columns.len(), 2);
        assert!(root.columns[0].pk && root.columns[1].fk);
        assert_eq!(graph.links.len(), 3);
        assert_eq!(graph.links[0].to.table, 0);
        assert_eq!(graph.links[1].to.table, 1);
        assert_eq!(graph.links[2].from.table, 2);
        assert!(graph.tables[2].rect.right() < root.rect.left());
        assert!(graph.tables[1].rect.left() > root.rect.right());
    }

    #[test]
    fn double_clicking_a_related_table_opens_its_oid_in_a_small_window() {
        let set = rows(&[
            "10|a|clientes|1|id|integer|t|||",
            "21|b|pedidos|1|cliente|integer|f|10|1|cliente_fk",
        ]);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut diagram = Diagram::default();
        let mut render = |time, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(470., 400.))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut opened = None;
            let frame = ctx.run_ui(input, |ui| {
                opened = diagram.show(ui, &set);
            });
            (frame, opened)
        };
        render(0., vec![]).0.drop_without_applying_deltas();
        let (frame, _) = render(0.1, vec![]);
        let pos = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "b.pedidos" => {
                    assert!(s.clip_rect.contains(t.pos));
                    Some(t.pos + vec2(5., 4.))
                }
                _ => None,
            })
            .expect("related table header");
        frame.drop_without_applying_deltas();
        for (time, expected) in [(0.2, None), (0.3, Some(21))] {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let (frame, opened) = render(time, events);
            frame.drop_without_applying_deltas();
            assert_eq!(opened, expected);
        }
    }

    #[test]
    fn draws_isolated_table_even_without_columns() {
        let set = rows(&["7|public|vazia||||f|||"]);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut diagram = Diagram::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(480., 300.))),
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| {
            assert_eq!(diagram.show(ui, &set), None);
        });
        for label in ["public.vazia", "Sem colunas", "Sem chaves estrangeiras"] {
            assert!(frame.shapes.iter().any(|s| matches!(
                &s.shape, egui::Shape::Text(t) if t.galley.text() == label
            )));
        }
        frame.drop_without_applying_deltas();
    }
}
