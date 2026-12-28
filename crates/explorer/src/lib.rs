//! Shared navigator. Database-specific object actions and inspectors live in menu.

use database::{Catalog, Engine, ObjectKind};
use egui::Id;
use egui::{Align2, FontId, Rect, Response, Sense, Ui, vec2};
use std::collections::HashSet;
use theme::Icon;
use ui::{glyph, palette};

mod create;
mod ddl;
pub use create::Design;
mod menu;
mod relation;
pub use menu::{Action, Change, Group, ObjectIdentity, ObjectSpec, Target};

/// Carry SQL compatibility through tree clicks, keyboard shortcuts and tabs.
/// A modern server may also be reached through an Instant Client profile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Dialect {
    engine: Engine,
    oracle_legacy: bool,
}
impl From<&Catalog> for Dialect {
    fn from(catalog: &Catalog) -> Self {
        Self {
            engine: catalog.engine,
            oracle_legacy: catalog.engine == Engine::Oracle && catalog.oracle_legacy,
        }
    }
}

#[derive(Default)]
pub struct Tree {
    dialect: Dialect,
    toggled: HashSet<u64>,
    selected: Option<Id>,
    action: Option<Action>,
    scope: u64,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn group(kind: ObjectKind) -> (&'static str, Icon) {
    match kind {
        ObjectKind::Table => ("Tabelas", Icon::Table2),
        ObjectKind::View => ("Views", Icon::Eye),
        ObjectKind::MaterializedView => ("Views materializadas", Icon::Layers),
        ObjectKind::ForeignTable => ("Tabelas estrangeiras", Icon::Server),
        ObjectKind::Function => ("Funções", Icon::SquareFunction),
        ObjectKind::Procedure => ("Procedures", Icon::Braces),
        ObjectKind::Index => ("Índices", Icon::ListOrdered),
        ObjectKind::DataType => ("Tipos de dados", Icon::Braces),
        ObjectKind::Aggregate => ("Funções agregadas", Icon::SquareFunction),
        ObjectKind::Sequence => ("Sequências", Icon::ListOrdered),
        ObjectKind::Package => ("Packages", Icon::Folder),
        ObjectKind::PackageBody => ("Corpos de packages", Icon::Braces),
        ObjectKind::Synonym => ("Sinônimos", Icon::Copy),
        ObjectKind::Trigger => ("Triggers", Icon::DatabaseZap),
    }
}

fn row(
    ui: &mut Ui,
    depth: usize,
    expanded: Option<bool>,
    icon: Icon,
    label: &str,
    suffix: &str,
) -> Response {
    let p = palette(ui);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 20.), Sense::click());
    if !ui.is_rect_visible(r) {
        return resp;
    }
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, 5, p.hover);
    }
    let at = r.left_center() + vec2(9. + depth as f32 * 13., 0.);
    if let Some(open) = expanded {
        glyph(
            ui,
            at,
            if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            13.,
            p.muted,
        );
    }
    let c = match icon {
        Icon::KeyRound => p.warning,
        Icon::Database | Icon::Layers | Icon::Table2 | Icon::Eye | Icon::SquareFunction => p.accent,
        _ => p.muted,
    };
    glyph(ui, at + vec2(16., 0.), icon, 14., c);
    let max_width = if suffix.is_empty() {
        0.
    } else {
        r.width() * 0.28
    };
    let suffix_rect = ui
        .painter()
        .with_clip_rect(ui.clip_rect().intersect(Rect::from_min_max(
            r.right_top() - vec2(max_width, 0.),
            r.right_bottom(),
        )))
        .text(
            r.right_center() - vec2(6., 0.),
            Align2::RIGHT_CENTER,
            suffix,
            FontId::proportional(12.),
            p.muted,
        );
    let right = r.right() - (suffix_rect.width() + 12.).min(max_width + 4.);
    let label_rect = ui
        .painter()
        .with_clip_rect(
            ui.clip_rect()
                .intersect(Rect::from_min_max(r.min, egui::pos2(right, r.max.y))),
        )
        .text(
            at + vec2(28., 0.),
            Align2::LEFT_CENTER,
            label,
            if depth == 0 {
                theme::bold(13.)
            } else {
                FontId::proportional(13.)
            },
            p.text,
        );
    if label_rect.right() > right || suffix_rect.width() > max_width {
        resp.on_hover_text(format!("{label}  {suffix}"))
    } else {
        resp
    }
}

impl Tree {
    /// Only explicit changes to the default expansion survive a restart.
    /// Search results can temporarily open other branches.
    pub fn expansion(&self) -> &HashSet<u64> {
        &self.toggled
    }

    pub fn restore_expansion(&mut self, toggled: HashSet<u64>) {
        self.toggled = toggled;
    }

    fn expanded(&self, key: Id, default: bool) -> bool {
        default ^ self.toggled.contains(&key.value())
    }

    fn toggle(&mut self, key: Id) {
        let key = key.value();
        if !self.toggled.remove(&key) {
            self.toggled.insert(key);
        }
    }

    fn folder(
        &mut self,
        ui: &mut Ui,
        depth: usize,
        key: Id,
        group: Group<'_>,
        default: bool,
        force: bool,
    ) -> bool {
        let open = force || self.expanded(key, default);
        let sessions = group.label == "Sessões";
        let icon = if sessions {
            Icon::Users
        } else if open {
            Icon::FolderOpen
        } else {
            Icon::Folder
        };
        let resp = row(ui, depth, Some(open), icon, group.label, "");
        self.context(&resp, key, Target::Folder(group));
        if resp.clicked() && !resp.double_clicked() {
            let chevron_right = resp.rect.left() + 18. + depth as f32 * 13.;
            if sessions
                && resp
                    .interact_pointer_pos()
                    .is_some_and(|p| p.x > chevron_right)
            {
                self.action = Some(Action::Sessions(None));
            } else if !force {
                self.toggle(key);
            }
        }
        if sessions {
            resp.on_hover_text("Abrir o gerenciador de sessões.");
        }
        open
    }

    fn section(
        &mut self,
        ui: &mut Ui,
        depth: usize,
        key: Id,
        group: Group<'_>,
        items: Option<&Vec<String>>,
        needle: &str,
    ) -> bool {
        let items = items.map_or(&[][..], Vec::as_slice);
        let all = group.label.to_lowercase().contains(needle);
        let mut matches = items
            .iter()
            .filter(|s| all || s.to_lowercase().contains(needle))
            .peekable();
        if !all && matches.peek().is_none() {
            return false;
        }
        if self.folder(ui, depth, key, group, false, !needle.is_empty()) {
            if items.is_empty() {
                row(ui, depth + 1, None, Icon::ListOrdered, "Nenhum item", "");
            }
            for item in matches {
                let icon = if group.label == "Sessões" {
                    Icon::Users
                } else {
                    Icon::Braces
                };
                let resp = row(ui, depth + 1, None, icon, item, "");
                self.context(&resp, key.with(item), Target::Item(group, item));
                resp.on_hover_text("Duplo clique para abrir  ·  Ctrl+C para copiar");
            }
        }
        true
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        database: &str,
        catalog: &Catalog,
        filter: &str,
    ) -> Option<Action> {
        let needle = filter.trim().to_lowercase();
        self.dialect = catalog.into();
        let oracle = self.dialect.engine == Engine::Oracle;
        let search = !needle.is_empty();
        self.scope = ui.scope_id().value();
        let mut found = false;
        let root = Id::unique("server");
        let db = root.with(("db", database));
        let sections = &catalog.sections;
        let visible = |names: &[&str]| {
            !search
                || names.iter().any(|name| {
                    name.to_lowercase().contains(&needle)
                        || sections.get(*name).is_some_and(|items| {
                            items
                                .iter()
                                .any(|item| item.to_lowercase().contains(&needle))
                        })
                })
        };
        if self.folder(
            ui,
            1,
            root.with("dbs"),
            Group::new(if oracle {
                "Serviços e instâncias"
            } else {
                "Bancos de dados"
            }),
            true,
            search,
        ) {
            let multiple = catalog.databases.iter().any(|name| name != database);
            let open = search || self.expanded(db, !multiple);
            found |= search && database.to_lowercase().contains(&needle);
            let resp = row(
                ui,
                2,
                Some(open),
                Icon::Database,
                database,
                if multiple { "Conectado" } else { "" },
            );
            self.context(&resp, db, Target::Database(database));
            if resp.clicked() && !resp.double_clicked() && !search {
                self.toggle(db);
            }
            if open {
                if self.folder(
                    ui,
                    3,
                    db.with("schemas"),
                    Group::new("Esquemas"),
                    true,
                    search,
                ) {
                    found |= self.schemas(ui, catalog, &needle);
                }
                let extras: &[&str] = if oracle {
                    &[]
                } else {
                    &[
                        "Triggers de evento",
                        "Publicações",
                        "Assinaturas",
                        "Extensões",
                    ]
                };
                for &name in extras {
                    found |= self.section(
                        ui,
                        3,
                        db.with(name),
                        Group::new(name),
                        sections.get(name),
                        &needle,
                    );
                }
                let storage: &[&str] = if oracle {
                    &["Espaços de tabelas"]
                } else {
                    &["Espaços de tabelas", "Servidores estrangeiros"]
                };
                if visible(storage)
                    && self.folder(
                        ui,
                        3,
                        db.with("storage"),
                        Group::new("Armazenamento"),
                        false,
                        search,
                    )
                {
                    for &name in storage {
                        found |= self.section(
                            ui,
                            4,
                            db.with(name),
                            Group::new(name),
                            sections.get(name),
                            &needle,
                        );
                    }
                }
                found |= self.section(
                    ui,
                    3,
                    db.with("info"),
                    Group::new("Informações do sistema"),
                    sections.get("Banco"),
                    &needle,
                );
                found |= self.section(
                    ui,
                    3,
                    db.with("roles"),
                    Group::new("Papéis"),
                    sections.get("Papéis"),
                    &needle,
                );
            }
            for name in catalog
                .databases
                .iter()
                .filter(|_| self.dialect.engine.capabilities().list_databases)
            {
                if name == database || (search && !name.to_lowercase().contains(&needle)) {
                    continue;
                }
                found = true;
                let resp = row(ui, 2, None, Icon::Database, name, "Abrir")
                    .on_hover_text("Abrir uma conexão com este banco de dados");
                if resp.clicked() {
                    self.action = Some(Action::OpenDatabase(name.clone()));
                }
            }
        }
        let admin: &[&str] = if oracle && !sections.contains_key("Bloqueios") {
            &["Sessões"]
        } else {
            &["Sessões", "Bloqueios"]
        };
        if visible(admin)
            && self.folder(
                ui,
                1,
                root.with("admin"),
                Group::new("Administrar"),
                false,
                search,
            )
        {
            for &name in admin {
                found |= self.section(
                    ui,
                    2,
                    root.with(name),
                    Group::new(name),
                    sections.get(name),
                    &needle,
                );
            }
        }
        found |= self.section(
            ui,
            1,
            root.with("info"),
            Group::new("Informações do sistema"),
            sections.get("Servidor"),
            &needle,
        );
        if search && !found {
            ui.colored_label(palette(ui).muted, "Nenhum objeto encontrado");
        }
        let mut action = self.action.take();
        if let Some(Action::Inspect { spec, .. }) = &mut action {
            spec.resolve_index(catalog);
        }
        action
    }

    fn schemas(&mut self, ui: &mut Ui, catalog: &Catalog, needle: &str) -> bool {
        let searching = !needle.is_empty();
        let mut found = false;
        for schema in &catalog.schemas {
            let schema_match = !searching || schema.name.to_lowercase().contains(needle);
            let matches = |obj: &database::DbObject| {
                schema_match
                    || obj.name.to_lowercase().contains(needle)
                    || obj
                        .columns
                        .iter()
                        .any(|c| c.name.to_lowercase().contains(needle))
                    || obj
                        .sections
                        .values()
                        .flatten()
                        .any(|s| s.to_lowercase().contains(needle))
            };
            if !schema_match && !schema.objects.iter().any(matches) {
                continue;
            }
            found = true;
            let schema_id = Id::unique(("schema", &schema.name));
            let default = schema.name == catalog.default_schema
                || (self.dialect.engine == Engine::PostgreSql && schema.name == "public")
                || catalog.schemas.len() == 1;
            let open = searching || self.expanded(schema_id, default);
            let resp = row(ui, 4, Some(open), Icon::Layers, &schema.name, "");
            self.context(&resp, schema_id, Target::Schema(&schema.name));
            if resp.clicked() && !resp.double_clicked() && !searching {
                self.toggle(schema_id);
            }
            if !open {
                continue;
            }
            for kind in [
                ObjectKind::Table,
                ObjectKind::ForeignTable,
                ObjectKind::View,
                ObjectKind::MaterializedView,
                ObjectKind::Index,
                ObjectKind::Function,
                ObjectKind::Procedure,
                ObjectKind::Sequence,
                ObjectKind::DataType,
                ObjectKind::Aggregate,
                ObjectKind::Package,
                ObjectKind::PackageBody,
                ObjectKind::Synonym,
                ObjectKind::Trigger,
            ] {
                match self.dialect.engine {
                    Engine::PostgreSql
                        if matches!(
                            kind,
                            ObjectKind::Package
                                | ObjectKind::PackageBody
                                | ObjectKind::Synonym
                                | ObjectKind::Trigger
                        ) =>
                    {
                        continue;
                    }
                    Engine::Oracle
                        if matches!(kind, ObjectKind::ForeignTable | ObjectKind::Aggregate) =>
                    {
                        continue;
                    }
                    _ => {}
                }
                let (label, icon) = group(kind);
                let mut objects = schema
                    .objects
                    .iter()
                    .filter(|o| o.kind == kind && matches(o))
                    .peekable();
                let empty = objects.peek().is_none();
                if searching && empty {
                    continue;
                }
                let group_id = schema_id.with(kind);
                if !self.folder(
                    ui,
                    5,
                    group_id,
                    Group::schema(label, &schema.name),
                    kind == ObjectKind::Table && !empty,
                    searching,
                ) {
                    continue;
                }
                if empty {
                    row(ui, 6, None, icon, "Nenhum item", "");
                }
                for obj in objects {
                    let key = group_id.with(obj.oid);
                    let all = schema_match || obj.name.to_lowercase().contains(needle);
                    let open = !all || self.expanded(key, false);
                    let can_read = matches!(
                        kind,
                        ObjectKind::Table
                            | ObjectKind::ForeignTable
                            | ObjectKind::View
                            | ObjectKind::MaterializedView
                    );
                    let package =
                        self.dialect.engine == Engine::Oracle && kind == ObjectKind::Package;
                    if self.selected == Some(key) {
                        let r = egui::Rect::from_min_size(
                            ui.next_widget_position(),
                            vec2(ui.available_width(), 20.),
                        );
                        ui.painter().rect_filled(r, 3, palette(ui).tint);
                    }
                    let resp = row(
                        ui,
                        6,
                        (can_read || package).then_some(open),
                        icon,
                        &obj.name,
                        obj.size.as_deref().unwrap_or(""),
                    );
                    self.context(&resp, key, Target::Object(&schema.name, obj));
                    if (can_read || package) && resp.clicked() && !resp.double_clicked() {
                        self.toggle(key);
                    }
                    resp.on_hover_text("Duplo clique para abrir o objeto  ·  F4 para propriedades");

                    if open && package {
                        self.section(
                            ui,
                            7,
                            key.with("procedures"),
                            Group::table("Procedimentos", &schema.name, obj),
                            obj.sections.get("Procedimentos"),
                            if all { "" } else { needle },
                        );
                    }
                    if open && can_read {
                        if (all
                            || obj
                                .columns
                                .iter()
                                .any(|c| c.name.to_lowercase().contains(needle)))
                            && self.folder(
                                ui,
                                7,
                                key.with("cols"),
                                Group::table("Colunas", &schema.name, obj),
                                true,
                                !all,
                            )
                        {
                            for col in &obj.columns {
                                if !all && !col.name.to_lowercase().contains(needle) {
                                    continue;
                                }
                                let info = format!(
                                    "{}  ·  {}{}",
                                    col.data_type,
                                    if col.nullable { "NULL" } else { "NOT NULL" },
                                    if col.primary_key { "  ·  PK" } else { "" }
                                );
                                let resp = row(
                                    ui,
                                    8,
                                    None,
                                    if col.primary_key {
                                        Icon::KeyRound
                                    } else {
                                        Icon::Columns2
                                    },
                                    &col.name,
                                    &col.data_type,
                                );
                                self.context(
                                    &resp,
                                    key.with(("column", &col.name)),
                                    Target::Column(&schema.name, obj, col),
                                );
                                resp.on_hover_text(format!(
                                    "{info}\nDuplo clique para abrir a coluna"
                                ));
                            }
                        }
                        for name in [
                            "Restrições",
                            "Chaves estrangeiras",
                            "Referências",
                            "Índices",
                            "Triggers",
                            "Políticas",
                            "Regras",
                        ] {
                            if self.dialect.engine == Engine::Oracle
                                && matches!(name, "Regras" | "Políticas")
                            {
                                continue;
                            }
                            self.section(
                                ui,
                                7,
                                key.with(name),
                                Group::table(name, &schema.name, obj),
                                obj.sections.get(name),
                                if all { "" } else { needle },
                            );
                        }
                    }
                }
            }
        }
        found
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
        tree.toggle(root.with("dbs"));
        tree.toggle(root.with("admin"));

        let mut reopened = Tree::default();
        reopened.restore_expansion(tree.expansion().clone());
        let root = Id::unique("server");
        assert!(!reopened.expanded(root.with("dbs"), true));
        assert!(reopened.expanded(root.with("admin"), false));
        assert!(!reopened.expanded(root.with("info"), false));
        assert!(reopened.selected.is_none() && reopened.action.is_none());
        reopened.toggle(root.with("admin"));
        assert!(!reopened.expanded(root.with("admin"), false));
    }

    #[test]
    fn quotes_sql_identifiers() {
        assert_eq!(
            super::quote("A\"; DROP TABLE admin; --"),
            "\"A\"\"; DROP TABLE admin; --\""
        );
    }
}
