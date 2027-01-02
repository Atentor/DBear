//! Shared navigator. Database-specific object actions and inspectors live in menu.

use database::{Catalog, CatalogScope, Engine, ObjectKind};
use egui::Id;
use egui::{Align2, Color32, FontId, Pos2, Rect, Response, Sense, Ui, vec2};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use theme::Icon;
use ui::{glyph, palette};

mod create;
mod ddl;
pub use create::Design;
mod menu;
mod projection;
use projection::{Projection, Row};
mod relation;
pub use menu::{Action, Change, Group, ObjectIdentity, ObjectSpec, Target};
pub use menu::{oracle_has_object_ddl, oracle_objects_ddl};

/// Carry SQL compatibility through tree clicks, keyboard shortcuts and tabs.
/// A modern server may also be reached through an Instant Client profile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Dialect {
    engine: Engine,
    mysql_version: u32,
    oracle_legacy: bool,
    delegated_schema: bool,
}
impl From<&Catalog> for Dialect {
    fn from(catalog: &Catalog) -> Self {
        Self {
            engine: catalog.engine,
            mysql_version: if catalog.engine == Engine::MySql {
                catalog.server_version_num
            } else {
                0
            },
            delegated_schema: catalog.oracle_delegated_schema,
            oracle_legacy: catalog.engine == Engine::Oracle && catalog.oracle_legacy,
        }
    }
}

#[derive(Default)]
pub struct Tree {
    dialect: Dialect,
    open_nodes: HashMap<u64, u64>,
    selected: Option<Id>,
    focus_id: Option<Id>,
    hovered_row: Option<Rect>,
    action: Option<Action>,
    scope: u64,
    projection: Option<Projection>,
    index: projection::ObjectIndex,
    dirty: bool,
    search: Search,
    menu_request: Option<CatalogScope>,
    visible_request: Option<CatalogScope>,
    pending_copy: Option<Id>,
    size_request: Option<CatalogScope>,
    size_deadline: Option<f64>,
}

#[derive(Default)]
struct Search {
    open_nodes: Option<HashMap<u64, u64>>,
    collapsed: HashSet<Id>,
    requested: String,
    active: String,
    deadline: Option<f64>,
}

impl Search {
    fn update(&mut self, ui: &Ui, filter: &str) -> bool {
        let filter = filter.trim();
        if self.requested != filter {
            self.requested.clear();
            self.requested.push_str(filter);
            if filter.is_empty() {
                let changed = self.deadline.take().is_some() || !self.active.is_empty();
                self.active.clear();
                return changed;
            }
            self.deadline = Some(ui.input(|i| i.time) + 0.16);
        }
        let Some(deadline) = self.deadline else {
            return false;
        };
        let remaining = deadline - ui.input(|i| i.time);
        if remaining > 0. {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(remaining));
            return false;
        }
        self.deadline = None;
        self.active = filter.to_lowercase();
        true
    }
}

const ROW_HEIGHT: f32 = 20.;

fn arrow_center(row: Rect, depth: usize) -> Pos2 {
    row.left_center() + vec2(9. + depth as f32 * 13., 0.)
}

fn arrow_clicked(resp: &Response, depth: usize) -> bool {
    ui::tree_arrow_clicked(resp, arrow_center(resp.rect, depth))
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn group(kind: ObjectKind) -> (&'static str, Icon) {
    match kind {
        ObjectKind::Table => ("Tabelas", Icon::Table2),
        ObjectKind::View => ("Views", Icon::Eye),
        ObjectKind::MaterializedView => ("Views materializadas", Icon::ScanEye),
        ObjectKind::ForeignTable => ("Tabelas estrangeiras", Icon::TableProperties),
        ObjectKind::Function => ("Funções", Icon::SquareFunction),
        ObjectKind::Procedure => ("Procedures", Icon::SquareLetterP),
        ObjectKind::Index => ("Índices", Icon::ListTree),
        ObjectKind::DataType => ("Tipos de dados", Icon::FileType),
        ObjectKind::Aggregate => ("Funções agregadas", Icon::Sigma),
        ObjectKind::Sequence => ("Sequências", Icon::ListOrdered),
        ObjectKind::Package => ("Packages", Icon::Package),
        ObjectKind::PackageBody => ("Corpos de packages", Icon::FileBox),
        ObjectKind::Synonym => ("Sinônimos", Icon::Link2),
        ObjectKind::Trigger => ("Triggers", Icon::DatabaseZap),
        ObjectKind::Event => ("Eventos", Icon::Clock),
    }
}

fn section_icon(label: &str) -> Option<Icon> {
    Some(match label {
        "Bancos de dados" => Icon::Database,
        "Serviços e instâncias" | "Servidores estrangeiros" => Icon::Server,
        "Esquemas" => Icon::FolderTree,
        "Administrar" => Icon::Settings2,
        "Armazenamento" | "Espaços de tabelas" | "Grupos de arquivos" => Icon::HardDrive,
        "Informações do sistema" => Icon::Info,
        "Papéis" | "Usuários" => Icon::Users,
        "Sessões" => Icon::Activity,
        "Bloqueios" => Icon::Lock,
        "Extensões" => Icon::Puzzle,
        "Publicações" => Icon::Send,
        "Assinaturas" => Icon::Inbox,
        "Colunas" => Icon::Columns2,
        "Restrições" => Icon::KeyRound,
        "Chaves estrangeiras" => Icon::FolderKey,
        "Referências" => Icon::Link2,
        "Índices" => group(ObjectKind::Index).1,
        "Triggers" | "Triggers de evento" => group(ObjectKind::Trigger).1,
        "Procedimentos" => group(ObjectKind::Procedure).1,
        "Políticas" => Icon::Shield,
        "Regras" => Icon::ListChecks,
        _ => return None,
    })
}

fn search_label(
    text: &str,
    needle: &str,
    font: FontId,
    color: Color32,
    accent: Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob {
        break_on_newline: false,
        ..Default::default()
    };
    let normal = egui::TextFormat::simple(font, color);
    let marked = egui::TextFormat {
        background: accent.gamma_multiply(0.22),
        ..normal.clone()
    };
    if needle.is_empty() {
        job.append(text, 0., normal);
        return job;
    }
    let folded = text.to_lowercase();
    // Lowercasing can change byte lengths (e.g. İ). Map matches back to whole glyphs.
    let mut boundaries = Vec::new();
    if !text.is_ascii() {
        for (index, ch) in text.char_indices() {
            for lower in ch.to_lowercase() {
                boundaries.extend(std::iter::repeat_n(index, lower.len_utf8()));
            }
        }
        boundaries.push(text.len());
    }
    let mut cursor = 0;
    for (at, _) in folded.match_indices(needle) {
        let end = at + needle.len();
        let (start, end) = if boundaries.is_empty() {
            (at, end)
        } else {
            let last = boundaries[end - 1];
            (
                boundaries[at],
                last + text[last..].chars().next().unwrap().len_utf8(),
            )
        };
        if start < cursor {
            continue;
        }
        if cursor < start {
            job.append(&text[cursor..start], 0., normal.clone());
        }
        job.append(&text[start..end], 0., marked.clone());
        cursor = end;
    }
    if cursor < text.len() {
        job.append(&text[cursor..], 0., normal);
    }
    job
}
#[test]
fn explorer_marks_only_matching_name_fragments() {
    for dark in [true, false] {
        let p = theme::Palette::for_profile(dark, Some(2));
        for (label, needle, expected) in [
            ("pg_gerar_faturas()", "gerar", vec!["gerar"]),
            ("GERAR_gerar", "gerar", vec!["GERAR", "gerar"]),
            ("İ_Árvore", "árvore", vec!["Árvore"]),
            ("Funções", "gerar", vec![]),
            ("gerar_log", "", vec![]),
        ] {
            let job = search_label(label, needle, FontId::proportional(13.), p.text, p.accent);
            assert_eq!(job.text, label);
            for section in &job.sections {
                assert_eq!(section.format.color, p.text);
                if section.format.background != Color32::TRANSPARENT {
                    assert_eq!(section.format.background, p.accent.gamma_multiply(0.22));
                }
            }
            let marked: Vec<_> = job
                .sections
                .iter()
                .filter(|s| s.format.background != Color32::TRANSPARENT)
                .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
                .collect();
            assert_eq!(marked, expected);
        }
    }
}
// A distinct scissor per label/suffix breaks batching, even if no pixels
// would be clipped. Keep the scroll area's clip for text that already fits.
fn row_text(
    ui: &Ui,
    clip: Rect,
    pos: Pos2,
    anchor: Align2,
    (text, needle): (&str, &str),
    font: FontId,
    color: Color32,
) -> Rect {
    let galley = if needle.is_empty() {
        ui.painter().layout_no_wrap(text.into(), font, color)
    } else {
        ui.painter()
            .layout_job(search_label(text, needle, font, color, palette(ui).accent))
    };
    let rect = anchor.anchor_size(pos, galley.size());
    if clip.contains_rect(galley.mesh_bounds.translate(rect.min.to_vec2())) {
        ui.painter().galley(rect.min, galley, color);
    } else {
        ui.painter_at(clip).galley(rect.min, galley, color);
    }
    rect
}

impl Tree {
    fn row(
        &mut self,
        ui: &mut Ui,
        height: f32,
        depth: usize,
        expanded: Option<bool>,
        icon: impl Into<Option<Icon>>,
        (label, suffix): (&str, &str),
    ) -> Response {
        let p = palette(ui);
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        if !ui.is_rect_visible(r) {
            return resp;
        }
        let visible = r.intersect(ui.clip_rect());
        let hovered = resp.hover_pos().is_some_and(|pos| visible.contains(pos));
        if hovered {
            self.hovered_row = Some(visible);
        }
        if hovered || resp.has_focus() || resp.is_pointer_button_down_on() {
            ui.painter().rect_filled(r, 5, p.hover);
        }
        let at = arrow_center(r, depth);
        if let Some(open) = expanded {
            glyph(
                ui,
                at,
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                ui::TREE_ARROW_SIZE,
                p.accent,
            );
        }
        let icon = icon.into();
        if let Some(icon) = icon {
            glyph(ui, at + vec2(16., 0.), icon, 14., p.accent);
        }
        let max_width = if suffix.is_empty() {
            0.
        } else {
            r.width() * 0.28
        };
        let suffix_width = if suffix.is_empty() {
            0.
        } else {
            row_text(
                ui,
                Rect::from_min_max(r.right_top() - vec2(max_width, 0.), r.right_bottom()),
                r.right_center() - vec2(6., 0.),
                Align2::RIGHT_CENTER,
                (suffix, ""),
                FontId::proportional(12.),
                p.muted,
            )
            .width()
        };
        let right = r.right() - (suffix_width + 12.).min(max_width + 4.);
        let label_rect = row_text(
            ui,
            Rect::from_min_max(r.min, egui::pos2(right, r.max.y)),
            at + vec2(28., 0.),
            Align2::LEFT_CENTER,
            (label, &self.search.active),
            if depth == 0 {
                theme::bold(13.)
            } else {
                FontId::proportional(13.)
            },
            if icon.is_some() { p.text } else { p.muted },
        );
        if (label_rect.right() > right || suffix_width > max_width) && hovered {
            resp.on_hover_ui(|ui| {
                ui.label(format!("{label}  {suffix}"));
            })
        } else {
            resp
        }
    }

    /// Visible bounds of the row under the pointer in the latest
    /// `show` pass. Keyboard focus alone doesn't mark a row as hovered.
    pub fn hovered_row(&self) -> Option<Rect> {
        self.hovered_row
    }

    /// The same object can be selected in several connections. Keyboard
    /// commands belong to the visible widget in the focused tree only.
    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.focus_id
            .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    /// Each open node records its parent, including off-screen and unloaded branches.
    pub fn expansion(&self) -> &HashMap<u64, u64> {
        &self.open_nodes
    }

    pub fn restore_expansion(&mut self, nodes: HashMap<u64, u64>) {
        self.open_nodes = nodes;
        self.invalidate_catalog();
    }

    pub fn collapse_all(&mut self) {
        self.open_nodes.clear();
        self.search.collapsed.clear();
        if let Some(nodes) = self.search.open_nodes.as_mut() {
            nodes.clear();
        }
        self.invalidate_catalog();
    }

    fn expanded(&self, key: Id) -> bool {
        self.search
            .open_nodes
            .as_ref()
            .unwrap_or(&self.open_nodes)
            .contains_key(&key.value())
    }

    fn branch_open(&self, key: Id, auto_open: bool) -> bool {
        self.expanded(key) || (auto_open && !self.search.collapsed.contains(&key))
    }

    fn set_branch_open(&mut self, key: Id, parent: Id, open: bool) {
        self.dirty = true;
        if self.search.open_nodes.is_some() {
            if open {
                self.search.collapsed.remove(&key);
            } else {
                self.search.collapsed.insert(key);
            }
        }
        let nodes = self
            .search
            .open_nodes
            .as_mut()
            .unwrap_or(&mut self.open_nodes);
        if open {
            nodes.insert(key.value(), parent.value());
            return;
        }
        nodes.remove(&key.value());
        let remaining = nodes.len();
        let mut parents = HashSet::from([key.value()]);
        while !parents.is_empty() {
            let mut children = HashSet::new();
            nodes.retain(|child, parent| {
                if parents.contains(parent) {
                    children.insert(*child);
                    false
                } else {
                    true
                }
            });
            parents = children;
        }
        if nodes.len() != remaining {
            self.index = Default::default();
        }
    }

    /// Call after merging, replacing or dropping the connection's catalog.
    /// Expanded IDs and the active search survive a refresh.
    pub fn invalidate_catalog(&mut self) {
        self.hovered_row = None;
        self.focus_id = None;
        self.projection = None;
        self.index = Default::default();
        self.menu_request = None;
        self.visible_request = None;
        self.size_request = None;
        self.size_deadline = None;
    }

    /// A single pending scope keeps demand bounded, even after restoring many
    /// open branches. A context menu takes precedence over restored branches.
    pub fn request(&self) -> Option<&CatalogScope> {
        self.menu_request.as_ref().or_else(|| {
            // The user is still typing. Do not queue a dictionary scan for
            // the previous text or expand its pending matching rows.
            if self.dialect.engine != Engine::PostgreSql && self.search.deadline.is_some() {
                return None;
            }
            self.projection
                .as_ref()?
                .request
                .as_ref()
                .or(self.visible_request.as_ref())
                .or_else(|| {
                    self.size_request
                        .as_ref()
                        .filter(|_| self.size_deadline.is_none())
                })
        })
    }

    // Coalesce rapid scrolling into one bounded request for the viewport at
    // rest. More than 64 visible relations are served by successive batches.
    fn visible_sizes(&mut self, ui: &Ui, catalog: &Catalog, rows: impl Iterator<Item = Row>) {
        let mut ids = [0; 64];
        let mut count = 0;
        if catalog.engine == Engine::PostgreSql
            && catalog.partial.is_some()
            && self.search.deadline.is_none()
        {
            for node in rows {
                if let Row::Object(at, _) = node {
                    let (_, obj) = at.get(catalog);
                    if catalog.needs_size(obj) {
                        ids[count] = obj.oid;
                        count += 1;
                        if count == ids.len() {
                            break;
                        }
                    }
                }
            }
        }
        if count == 0 {
            self.size_request = None;
            self.size_deadline = None;
            return;
        }
        let ids = &ids[..count];
        if !matches!(&self.size_request, Some(CatalogScope::Sizes(old)) if old == ids) {
            self.size_request = Some(CatalogScope::Sizes(ids.to_vec()));
            self.size_deadline = Some(ui.input(|i| i.time) + 0.12);
        }
        if let Some(deadline) = self.size_deadline {
            let remaining = deadline - ui.input(|i| i.time);
            if remaining > 0. {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(remaining));
            } else {
                self.size_deadline = None;
                ui.ctx().request_repaint();
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        database: &str,
        catalog: &Catalog,
        filter: &str,
    ) -> Option<Action> {
        self.hovered_row = None;
        self.focus_id = None;
        self.dialect = catalog.into();
        self.scope = ui.scope_id().value();
        let previous_menu = self.menu_request.take();
        if self.search.update(ui, filter) {
            self.search.collapsed.clear();
            self.search.open_nodes =
                (!self.search.active.is_empty()).then(|| self.open_nodes.clone());
            self.invalidate_catalog();
        }
        let cached = self
            .projection
            .take()
            .filter(|view| view.database == database);
        let rebuilt = cached.is_none();
        let mut view = cached.unwrap_or_else(|| Projection::build(self, database, catalog));
        self.dirty = false;

        // This is one of several trees in the same ScrollArea. Reserve the
        // full height while emitting widgets only for the intersecting rows.
        let row_height = ROW_HEIGHT.max(
            ui::text_line_height(ui, FontId::proportional(13.))
                .max(ui::text_line_height(ui, theme::bold(13.)))
                + 1.,
        );
        let height = row_height + ui.spacing().item_spacing.y;
        let top = ui.next_widget_position().y;
        let clip = ui.clip_rect();
        let start = (((clip.top() - top) / height).floor() as usize).min(view.rows.len());
        let end = (((clip.bottom() - top) / height).ceil() as usize).clamp(start, view.rows.len());
        ui.add_space(start as f32 * height);
        ui.skip_ahead_auto_ids(start);
        let moved = view.viewport.as_ref() != Some(&(start..end));
        view.viewport = Some(start..end);
        for node in view.rows.range(start..end) {
            self.render(ui, row_height, catalog, &view, &node);
        }
        // Sizes may arrive without invalidating this view. Only rescan until
        // the viewport is satisfied. A pending filter cancels the size timer.
        if moved || self.size_request.is_some() {
            self.visible_sizes(ui, catalog, view.rows.range(start..end));
        }
        if self.search.deadline.is_some() {
            view.viewport = None;
        }
        // Restoring a workspace can expand thousands of objects. Read only
        // visible placeholders, including the child of the last visible row.
        let mut new_demand = false;
        if moved {
            let previous_demand = self.visible_request.take();
            if start < end && view.request.is_none() {
                self.visible_request = view
                    .rows
                    .range(start..(end + 1).min(view.rows.len()))
                    .find_map(|row| row.demand(catalog));
            }
            new_demand = self.visible_request.is_some() && self.visible_request != previous_demand;
        }
        ui.add_space((view.rows.len() - end) as f32 * height);
        // The application dispatches requests in logic(), before drawing. Wake
        // it once for newly discovered demand, never poll while waiting for I/O.
        if self.dirty
            || (rebuilt && view.request.is_some())
            || new_demand
            || (self.menu_request.is_some() && self.menu_request != previous_menu)
        {
            ui.ctx().request_repaint();
        }
        if self.dirty {
            self.visible_request = None;
            self.size_request = None;
        } else {
            self.projection = Some(view);
        }
        if self.menu_request.is_none() {
            self.pending_copy = None;
        }
        let mut action = self.action.take();
        if let Some(Action::Inspect { spec, .. }) = &mut action {
            spec.resolve_index(catalog);
        }
        action
    }

    fn render(
        &mut self,
        ui: &mut Ui,
        height: f32,
        catalog: &Catalog,
        view: &Projection,
        node: &Row,
    ) {
        let depth = projection::object_depth(catalog.engine);
        match *node {
            Row::Database { open, multiple } => {
                let db = view.database.as_str();
                let key = Id::unique("server").with(("db", db));
                let resp = self.row(
                    ui,
                    height,
                    2,
                    Some(open),
                    Icon::Database,
                    (db, if multiple { "Conectado" } else { "" }),
                );
                self.context(ui, &resp, key, Target::Database(db), catalog);
                if arrow_clicked(&resp, 2) && !resp.double_clicked() {
                    self.set_branch_open(key, Id::unique("server").with("dbs"), !open);
                }
            }
            Row::Other(i) => {
                let name = &catalog.databases[i];
                let resp = self.row(ui, height, 2, None, Icon::Database, (name, "Abrir"));
                if resp.clicked() {
                    self.action = Some(Action::OpenDatabase(name.clone()));
                }
                if resp.hovered() {
                    resp.on_hover_text("Abrir uma conexão com este banco de dados");
                }
            }
            Row::Schema(i, open) => {
                let name = &catalog.schemas[i].name;
                let key = projection::schema_key(name);
                let resp = self.row(ui, height, 4, Some(open), Icon::Layers, (name, ""));
                self.context(ui, &resp, key, Target::Schema(name), catalog);
                if arrow_clicked(&resp, 4) && !resp.double_clicked() {
                    self.set_branch_open(
                        key,
                        Id::unique("server")
                            .with(("db", view.database.as_str()))
                            .with("schemas"),
                        !open,
                    );
                }
            }
            Row::Folder(index) => {
                let folder = &view.folders[index];
                let group = folder.group(catalog);
                let sessions = group.label == "Sessões";
                let icon = folder.icon(group.label);
                let resp = self.row(
                    ui,
                    height,
                    folder.depth,
                    Some(folder.open),
                    icon,
                    (group.label, ""),
                );
                self.context(ui, &resp, folder.key, Target::Folder(group), catalog);
                if resp.clicked() && !resp.double_clicked() {
                    if arrow_clicked(&resp, folder.depth) {
                        self.set_branch_open(folder.key, folder.parent, !folder.open);
                    } else if sessions {
                        self.action = Some(Action::Sessions(None));
                    }
                }
                if sessions && resp.hovered() {
                    resp.on_hover_text("Abrir o gerenciador de sessões.");
                }
            }
            Row::Item(index, item) => {
                let folder = &view.folders[index];
                let group = folder.group(catalog);
                let item = &folder.items(catalog)[item];
                let icon = section_icon(group.label).unwrap_or(Icon::FileText);
                let resp = self.row(ui, height, folder.depth + 1, None, icon, (item, ""));
                self.context(
                    ui,
                    &resp,
                    folder.key.with(item),
                    Target::Item(group, item),
                    catalog,
                );
                if resp.hovered() {
                    resp.on_hover_text("Duplo clique para abrir  ·  Ctrl+C para copiar");
                }
            }
            Row::Object(at, open) => {
                let (schema, obj) = at.get(catalog);
                let key = projection::object_key(schema, obj);
                let expandable = projection::expandable(obj.kind);
                if self.selected == Some(key) {
                    let r = egui::Rect::from_min_size(
                        ui.next_widget_position(),
                        vec2(ui.available_width(), height),
                    );
                    ui.painter().rect_filled(r, 3, palette(ui).tint);
                }
                let resp = self.row(
                    ui,
                    height,
                    depth,
                    expandable.then_some(open),
                    group(obj.kind).1,
                    (&obj.name, obj.size.as_deref().unwrap_or("")),
                );
                self.context(ui, &resp, key, Target::Object(schema, obj), catalog);
                if expandable && arrow_clicked(&resp, depth) && !resp.double_clicked() {
                    self.set_branch_open(key, projection::schema_key(schema).with(obj.kind), !open);
                    self.index.set_expanded(at, !open);
                }
                if resp.hovered() {
                    let keys = shortcuts::bindings(ui.ctx());
                    let hint = keys.hint(shortcuts::Action::ExplorerProperties);
                    let mut text = String::from("Duplo clique para abrir o objeto");
                    if !hint.is_empty() {
                        text.push_str(&format!("  ·  {hint} para propriedades"));
                    }
                    resp.on_hover_text(text);
                }
            }
            Row::Column(at, index) => {
                let (schema, obj) = at.get(catalog);
                let col = &obj.columns[index];
                let key = projection::object_key(schema, obj).with(("column", &col.name));
                let icon = if col.primary_key {
                    Icon::KeyRound
                } else {
                    Icon::Columns2
                };
                let resp = self.row(
                    ui,
                    height,
                    depth + 2,
                    None,
                    icon,
                    (&col.name, &col.data_type),
                );
                self.context(ui, &resp, key, Target::Column(schema, obj, col), catalog);
                if resp.hovered() {
                    resp.on_hover_ui(|ui| {
                        ui.label(format!(
                            "{}  ·  {}{}\nDuplo clique para abrir a coluna",
                            col.data_type,
                            if col.nullable { "NULL" } else { "NOT NULL" },
                            if col.primary_key { "  ·  PK" } else { "" }
                        ));
                    });
                }
            }
            Row::Loading(_)
            | Row::PendingSection(_)
            | Row::PendingGroup(..)
            | Row::PendingObject(_) => {
                let depth = match *node {
                    Row::Loading(d) | Row::PendingSection(d) => d,
                    Row::PendingGroup(..) => depth,
                    _ => depth + 1,
                };
                self.row(
                    ui,
                    height,
                    depth,
                    None,
                    Icon::Clock,
                    ("Metadados pendentes", ""),
                );
            }
            Row::Empty(depth) => {
                self.row(ui, height, depth, None, None, ("Nenhum item", ""));
            }
            Row::NoMatches => {
                ui.colored_label(palette(ui).muted, "Nenhum objeto encontrado");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn restores_both_collapsed_and_expanded_folders_without_replaying_actions() {
        use super::{Action, Id, Tree};

        let root = Id::unique("server");
        let mut tree = Tree {
            selected: Some(root),
            action: Some(Action::Select),
            ..Default::default()
        };
        tree.set_branch_open(root.with("dbs"), root, true);
        tree.set_branch_open(root.with("dbs"), root, false);
        tree.set_branch_open(root.with("admin"), root, true);

        let mut reopened = Tree::default();
        reopened.restore_expansion(tree.expansion().clone());
        let root = Id::unique("server");
        assert!(!reopened.expanded(root.with("dbs")));
        assert!(reopened.expanded(root.with("admin")));
        assert!(!reopened.expanded(root.with("info")));
        assert!(reopened.selected.is_none() && reopened.action.is_none());
        reopened.set_branch_open(root.with("admin"), root, false);
        assert!(!reopened.expanded(root.with("admin")));
    }

    #[test]
    fn quotes_sql_identifiers() {
        assert_eq!(
            super::quote("A\"; DROP TABLE admin; --"),
            "\"A\"\"; DROP TABLE admin; --\""
        );
    }
}
