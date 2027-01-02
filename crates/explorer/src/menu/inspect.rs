//! Only describe pages here. The active page is fetched over the tab's own session.
use super::*;
use crate::{group, relation};
use database::{Catalog, CatalogScope, Profile};
use serde::{Deserialize, Serialize};

mod grid;
mod impact;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Key {
    Database,
    Schema(String),
    Object(Kind, u32),
    Column(u32, String),
    Item(Option<u32>, String, String),
}

impl Key {
    fn icon(&self) -> Icon {
        match self {
            Self::Database => Icon::Database,
            Self::Schema(_) => Icon::Layers,
            Self::Object(kind, _) => group(*kind).1,
            Self::Column(..) => Icon::Columns2,
            Self::Item(_, label, _) => crate::section_icon(label).unwrap_or(Icon::FileText),
        }
    }
}

/// A tab can be identified offline. Only a live catalog can supply its queries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<(String, Kind)>,
    key: Key,
    title: String,
    path: String,
}

impl ObjectIdentity {
    pub fn icon(&self) -> Icon {
        self.key.icon()
    }
}

#[derive(Clone, Debug)]
pub struct ObjectSpec {
    key: Key,
    pub(super) dialect: Dialect,
    // Keep the known owner even if a DROP or a role change hides the OID.
    object_group: Option<(String, Kind)>,
    pub title: String,
    pub path: String,
    pub icon: Icon,
    pub summary: Option<String>,
    pub sections: Vec<(&'static str, String)>,
    pub data: Option<String>,
    pub data_keys: Vec<String>,
    pub diagram: Option<u32>,
    pub can_drop: bool,
}

impl ObjectSpec {
    pub fn identity(&self) -> ObjectIdentity {
        ObjectIdentity {
            group: self.object_group.clone(),
            key: self.key.clone(),
            title: self.title.clone(),
            path: self.path.clone(),
        }
    }

    pub fn offline(identity: ObjectIdentity, profile: &Profile) -> Box<Self> {
        let dialect = Dialect {
            engine: profile.engine,
            mysql_version: 0,
            delegated_schema: !profile.schema.is_empty() && profile.user != profile.schema,
            oracle_legacy: profile.engine == Engine::Oracle && profile.oracle_legacy,
        };
        let title = if identity.key == Key::Database {
            profile.database.clone()
        } else {
            identity.title
        };
        let mut spec = Self::empty(dialect, identity.key, title, identity.path);
        spec.object_group = identity.group;
        Box::new(spec)
    }

    pub fn engine(&self) -> Engine {
        self.dialect.engine
    }

    pub fn mysql_version(&self) -> u32 {
        self.dialect.mysql_version
    }

    pub fn oracle_legacy(&self) -> bool {
        self.dialect.oracle_legacy
    }

    /// The grid and "Abrir SQL" use the same database-specific pagination.
    pub fn data_sql(&self, page: Option<(usize, usize)>) -> String {
        let base = self
            .data
            .as_deref()
            .expect("data page without a projection");
        match page {
            Some((limit, offset)) => {
                self.engine()
                    .page_sql_for(base, limit, offset, self.oracle_legacy())
            }
            None if self.engine() == Engine::PostgreSql => format!("{base};"),
            None => base.to_owned(),
        }
    }

    pub fn relation(catalog: &Catalog, oid: u32) -> Option<Box<Self>> {
        catalog.schemas.iter().find_map(|schema| {
            schema
                .objects
                .iter()
                .find(|o| o.oid == oid && readable(o.kind))
                .map(|obj| Box::new(Self::new(catalog.into(), Target::Object(&schema.name, obj))))
        })
    }

    pub fn owner(&self) -> Option<&str> {
        match &self.key {
            Key::Schema(name) => Some(name),
            _ => self.object_group.as_ref().map(|(owner, _)| owner.as_str()),
        }
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.dialect == other.dialect && self.key == other.key && self.owner() == other.owner()
    }

    pub fn script_query(&self) -> Option<&str> {
        self.sections
            .iter()
            .find(|(page, _)| *page == "DDL")
            .map(|(_, query)| query.as_str())
    }

    pub fn has_script(&self) -> bool {
        self.script_query().is_some()
    }

    pub fn inline_script(&self) -> bool {
        self.replaceable_definition()
            || self.engine() == Engine::SqlServer
                && matches!(
                    self.key,
                    Key::Object(
                        Kind::View | Kind::Function | Kind::Procedure | Kind::Trigger,
                        _
                    )
                )
            || self.engine() == Engine::MySql && matches!(self.key, Key::Object(Kind::View, _))
            || self.engine() == Engine::PostgreSql
                && matches!(
                    self.key,
                    Key::Object(Kind::Function | Kind::Procedure | Kind::View, _)
                )
    }

    pub fn editable_script_query(&self) -> Option<(u32, String)> {
        let Key::Object(kind, oid) = self.key else {
            return None;
        };
        let owner = self.owner()?;
        if self.engine() == Engine::SqlServer && self.inline_script() {
            return Some((oid, format!("/*dbear:edit-mssql*/ {oid}")));
        }
        if self.engine() == Engine::MySql && self.inline_script() {
            return Some((oid, format!("/*dbear:edit-view*/ {}", self.script_query()?)));
        }
        (self.engine() == Engine::PostgreSql && self.inline_script())
            .then(|| (oid, crate::ddl::replacement(owner, kind, oid)))
    }

    pub fn is_database(&self) -> bool {
        matches!(self.key, Key::Database)
    }

    /// DBMS_METADATA provides CREATE OR REPLACE for these Oracle objects.
    /// Tables and materialized views must never be dropped to emulate a replace.
    pub fn replaceable_definition(&self) -> bool {
        self.engine() == Engine::Oracle
            && matches!(
                self.key,
                Key::Object(
                    Kind::Function
                        | Kind::Procedure
                        | Kind::Package
                        | Kind::PackageBody
                        | Kind::View
                        | Kind::Synonym
                        | Kind::Trigger
                        | Kind::DataType,
                    _
                )
            )
    }

    fn parent<'a>(&self, catalog: &'a Catalog) -> Option<(&'a database::Schema, &'a DbObject)> {
        let (oid, kind) = match &self.key {
            Key::Object(kind, oid) => (*oid, Some(*kind)),
            Key::Item(Some(oid), label, _)
                if label == "Procedimentos" && self.engine() == Engine::Oracle =>
            {
                (*oid, Some(Kind::Package))
            }
            Key::Item(Some(oid), label, _)
                if matches!(self.engine(), Engine::MySql | Engine::SqlServer)
                    && label == "Parâmetros" =>
            {
                (*oid, Some(self.object_group.as_ref()?.1))
            }
            Key::Column(oid, _) | Key::Item(Some(oid), _, _) => (*oid, None),
            _ => return None,
        };
        catalog
            .schemas
            .iter()
            .filter(|schema| {
                self.object_group
                    .as_ref()
                    .is_none_or(|(owner, _)| *owner == schema.name)
            })
            .find_map(|schema| {
                schema
                    .objects
                    .iter()
                    .find(|o| {
                        o.oid == oid && kind.map_or_else(|| readable(o.kind), |k| k == o.kind)
                    })
                    .filter(|obj| {
                        // Version 1 bookmarks predate the structured owner. Match their
                        // full displayed path before reusing an OID from a new catalog.
                        if self.object_group.is_some() {
                            return true;
                        }
                        let expected = match &self.key {
                            Key::Object(kind, _) => {
                                format!("{}  /  {}  /  {}", schema.name, group(*kind).0, self.title)
                            }
                            Key::Column(_, name) => {
                                format!("{}  /  {}  /  Colunas  /  {name}", schema.name, obj.name)
                            }
                            Key::Item(Some(_), label, name) => {
                                format!("{}  /  {}  /  {label}  /  {name}", schema.name, obj.name)
                            }
                            _ => return false,
                        };
                        self.path == expected
                    })
                    .map(|obj| (schema, obj))
            })
    }

    /// Refresh the object's identity before requesting any of its details.
    pub fn group_scope(&self, catalog: &Catalog) -> Option<CatalogScope> {
        if let Some((owner, kind)) = &self.object_group {
            return Some(CatalogScope::Group(owner.clone(), *kind));
        }
        let (schema, object) = self.parent(catalog)?;
        Some(CatalogScope::Group(schema.name.clone(), object.kind))
    }

    fn item_kind(&self) -> Option<Kind> {
        let Key::Item(Some(_), label, _) = &self.key else {
            return None;
        };
        match label.as_str() {
            "Índices" if matches!(self.engine(), Engine::PostgreSql | Engine::Oracle) => {
                Some(Kind::Index)
            }
            "Triggers" if matches!(self.engine(), Engine::Oracle | Engine::SqlServer) => {
                Some(Kind::Trigger)
            }
            _ => None,
        }
    }

    /// Resolve a saved OID in stages when opening or restoring a tab. A
    /// missing OID in a complete name list is a dropped object, not a reason
    /// to follow another object which happens to have the same name.
    pub fn scope(&self, catalog: &Catalog) -> CatalogScope {
        match self.key {
            Key::Database | Key::Schema(_) => return CatalogScope::Roots,
            Key::Item(None, ..) => return CatalogScope::Sections,
            _ => {}
        }
        let Some((schema, obj)) = self.parent(catalog) else {
            return CatalogScope::Names;
        };
        if !crate::projection::expandable(obj.kind) {
            return CatalogScope::Roots;
        }
        let details = crate::projection::details(&schema.name, obj);
        if let Some(kind) = self.item_kind()
            && catalog.loaded(&details)
        {
            return CatalogScope::Group(schema.name.clone(), kind);
        }
        details
    }

    /// The tree lists indexes both under their schema and under the indexed table.
    pub fn resolve_index(&mut self, catalog: &Catalog) {
        if let Some(kind) = self.item_kind()
            && let Key::Item(Some(_), label, name) = &self.key
            && let Some((schema, parent)) = self.parent(catalog)
            && parent
                .sections
                .get(label)
                .is_some_and(|items| items.contains(name))
            && let Some(index) = schema
                .objects
                .iter()
                .find(|o| o.kind == kind && o.name == *name)
        {
            *self = Self::new(catalog.into(), Target::Object(&schema.name, index));
        }
    }

    pub fn target<'a>(&'a self, catalog: &'a Catalog) -> Option<Target<'a>> {
        if self.dialect.engine != catalog.engine {
            return None;
        }
        match &self.key {
            Key::Database => return Some(Target::Database(&self.title)),
            Key::Schema(name) => {
                return catalog
                    .schemas
                    .iter()
                    .find(|s| s.name == *name)
                    .map(|s| Target::Schema(&s.name));
            }
            Key::Item(None, label, name) => {
                if label != "Informações do sistema" && !catalog.sections.get(label)?.contains(name)
                {
                    return None;
                }
                return Some(Target::Item(Group::new(label), name));
            }
            _ => {}
        }
        let (schema, obj) = self.parent(catalog)?;
        let schema = schema.name.as_str();
        match &self.key {
            Key::Column(_, name) => Some(Target::Column(
                schema,
                obj,
                obj.columns.iter().find(|c| c.name == *name)?,
            )),
            Key::Item(_, label, name) => obj
                .sections
                .get(label)?
                .contains(name)
                .then_some(Target::Item(Group::table(label, schema, obj), name)),
            _ => Some(Target::Object(schema, obj)),
        }
    }

    // Rebuild qualified SQL after a rename or a schema move. Do not follow a
    // replacement table which happens to have the same name but a different OID.
    pub fn refresh(&mut self, catalog: &Catalog) -> bool {
        let Some(target) = self.target(catalog) else {
            return false;
        };
        let updated = Self::new(catalog.into(), target);
        if updated.sections.is_empty() {
            return false;
        }
        *self = updated;
        true
    }

    pub fn show_menu(&self, ui: &mut Ui, catalog: &Catalog) -> Option<Action> {
        let target = self.target(catalog)?;
        if let Target::Object(schema, obj) = target
            && catalog.partial.is_some()
            && crate::projection::expandable(obj.kind)
            && !catalog.loaded(&crate::projection::details(schema, obj))
        {
            // A schema inspector can select a relation before the tree has
            // read its columns. Opening it routes through the metadata reader.
            if ui.button("Abrir objeto…").clicked() {
                ui.close();
                return target.open(catalog);
            }
            return None;
        }
        let mut action = None;
        target.show_menu(self.dialect, ui, &mut action);
        action.map(|action| target.route_for(self.dialect, action))
    }

    fn empty(dialect: Dialect, key: Key, title: String, path: String) -> Self {
        let icon = key.icon();
        Self {
            key,
            dialect,
            object_group: None,
            title,
            path,
            icon,
            summary: None,
            sections: Vec::new(),
            data: None,
            data_keys: Vec::new(),
            diagram: None,
            can_drop: false,
        }
    }

    fn new(dialect: Dialect, target: Target<'_>) -> Self {
        let (key, title, path) = match target {
            Target::Database(name) => (
                Key::Database,
                name,
                if dialect.engine == Engine::Oracle {
                    format!("Serviço ou SID  /  {name}")
                } else {
                    format!("Banco de dados  /  {name}")
                },
            ),
            Target::Schema(name) => (
                Key::Schema(name.into()),
                name,
                format!("Esquemas  /  {name}"),
            ),
            Target::Object(schema, obj) => {
                let label = group(obj.kind).0;
                (
                    Key::Object(obj.kind, obj.oid),
                    obj.name.as_str(),
                    format!("{schema}  /  {label}  /  {}", obj.name),
                )
            }
            Target::Column(schema, obj, col) => (
                Key::Column(obj.oid, col.name.clone()),
                col.name.as_str(),
                format!("{schema}  /  {}  /  Colunas  /  {}", obj.name, col.name),
            ),
            Target::Item(g, name) => {
                let parent = match (g.schema, g.parent) {
                    (Some(schema), Some(obj)) => format!("{schema}  /  {}  /  ", obj.name),
                    _ => String::new(),
                };
                (
                    Key::Item(g.parent.map(|o| o.oid), g.label.into(), name.into()),
                    name,
                    format!("{parent}{}  /  {name}", g.label),
                )
            }
            Target::Folder(_) => unreachable!("folders navigate to their parent's page"),
        };
        let mut spec = Self::empty(dialect, key, title.to_owned(), path);
        spec.object_group = match target {
            Target::Object(owner, obj) | Target::Column(owner, obj, _) => {
                Some((owner.to_owned(), obj.kind))
            }
            Target::Item(group, _) => group
                .schema
                .zip(group.parent)
                .map(|(owner, obj)| (owner.to_owned(), obj.kind)),
            _ => None,
        };
        if dialect.engine == Engine::SqlServer {
            mssql::populate(&mut spec, target);
            return spec;
        }
        if dialect.engine == Engine::MySql {
            mysql::populate(&mut spec, target);
            return spec;
        }
        if dialect.engine == Engine::Oracle {
            oracle::populate(&mut spec, target);
            if let Target::Object(schema, obj) = target {
                spec.sections.push(("Impacto", impact::oracle(schema, obj)));
            }
            return spec;
        }
        if let Target::Object(schema, obj) = target
            && readable(obj.kind)
        {
            spec.summary = Some(relation::summary(schema, obj));
            spec.sections = relation::sections(schema, obj);
            spec.sections
                .push(("Impacto", impact::postgres(schema, obj, "pg_class")));
            spec.data = Some(select_relation(schema, obj, "*"));
            spec.data_keys = primary_keys(obj);
            spec.diagram = Some(obj.oid);
            spec.can_drop = true;
            return spec;
        }
        // Reuse the read-only queries from the context menu. Never run a script,
        // COUNT, user routine, or a data preview when opening properties.
        for entry in build(target).0 {
            if let Command::One(Action::Change(change)) = &entry.command {
                spec.can_drop |= change.new_name.is_none();
            }
            let Command::One(Action::Query { sql, .. }) = entry.command else {
                continue;
            };
            let label = match entry.title {
                "Propriedades" => "Geral",
                "Ver definição" => "DDL",
                "Ver associações" => "Associações",
                "Listar objetos" => "Objetos",
                "Consultar valor" => "Valor atual",
                "Valores distintos" => "Valores distintos",
                _ => continue,
            };
            spec.sections.push((label, sql));
        }
        match target {
            Target::Database(_) => {
                spec.sections.extend([
                    ("Esquemas", "SELECT schema_name AS esquema, schema_owner AS proprietario FROM information_schema.schemata WHERE schema_name = pg_catalog.current_schema();".into()),
                    ("Tamanho das tabelas", SIZES.into()),
                    ("Bloqueios", LOCKS.into()),
                ]);
            }
            Target::Schema(name) => {
                let name = literal(name);
                for (label, kinds) in [
                    ("Tabelas", "'r','p','f'"),
                    ("Views", "'v','m'"),
                    ("Índices", "'i','I'"),
                    ("Sequências", "'S'"),
                ] {
                    spec.sections.push((label, format!(r#"SELECT c.relname AS "Nome", pg_catalog.pg_get_userbyid(c.relowner) AS "Proprietário",
        pg_catalog.obj_description(c.oid, 'pg_class') AS "Comentário", c.oid AS "OID"
FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {name} AND c.relkind IN ({kinds}) ORDER BY 1;"#)));
                }
                spec.sections.push(("Rotinas", format!(r#"SELECT p.proname AS "Nome", pg_catalog.pg_get_function_identity_arguments(p.oid) AS "Argumentos",
       pg_catalog.pg_get_function_result(p.oid) AS "Retorno", l.lanname AS "Linguagem", p.oid AS "OID"
FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
JOIN pg_catalog.pg_language l ON l.oid = p.prolang WHERE n.nspname = {name} ORDER BY 1,2;"#)));
            }
            Target::Object(schema, obj) => {
                let oid = crate::ddl::scoped_oid(schema, obj);
                match obj.kind {
                    Kind::Function | Kind::Procedure | Kind::Aggregate => {
                        spec.sections.push((
                            "Parâmetros",
                            format!(
                                r#"SELECT a.pos AS "Posição", p.proargnames[a.pos] AS "Nome",
       pg_catalog.format_type(a.typ, NULL) AS "Tipo",
       CASE p.proargmodes[a.pos] WHEN 'o' THEN 'OUT' WHEN 'b' THEN 'INOUT'
          WHEN 'v' THEN 'VARIADIC' WHEN 't' THEN 'TABLE' ELSE 'IN' END AS "Modo"
FROM pg_catalog.pg_proc p CROSS JOIN LATERAL
     pg_catalog.unnest(coalesce(p.proallargtypes, p.proargtypes::oid[])) WITH ORDINALITY a(typ, pos)
WHERE p.oid = {oid} ORDER BY a.pos;"#
                            ),
                        ));
                    }
                    Kind::Index => {
                        spec.sections.push((
                            "Colunas",
                            format!(
                                r#"SELECT i.indrelid::regclass AS "Tabela", k AS "Posição",
       pg_catalog.pg_get_indexdef(i.indexrelid, k, true) AS "Expressão",
       i.indisunique AS "Único", i.indisprimary AS "Primário", i.indisvalid AS "Válido"
FROM pg_catalog.pg_index i CROSS JOIN LATERAL pg_catalog.generate_series(1, i.indnatts) k
WHERE i.indexrelid = {oid} ORDER BY k;"#
                            ),
                        ));
                    }
                    Kind::DataType if obj.is_domain => {
                        spec.sections.push(("Restrições", format!("SELECT conname AS nome, pg_catalog.pg_get_constraintdef(oid) AS expressao FROM pg_catalog.pg_constraint WHERE contypid = {oid} ORDER BY 1;")));
                    }
                    Kind::DataType => {
                        spec.sections.push(("Valores",format!("SELECT enumlabel AS valor FROM pg_catalog.pg_enum WHERE enumtypid = {oid} ORDER BY enumsortorder;")));
                        spec.sections.push(("Atributos",format!("SELECT attname AS nome, pg_catalog.format_type(atttypid, atttypmod) AS tipo FROM pg_catalog.pg_attribute WHERE attrelid = (SELECT typrelid FROM pg_catalog.pg_type WHERE oid = {oid}) AND attnum > 0 AND NOT attisdropped ORDER BY attnum;")));
                    }
                    _ => {}
                }
                let catalog = match obj.kind {
                    Kind::DataType => "pg_type",
                    Kind::Function | Kind::Procedure | Kind::Aggregate => "pg_proc",
                    _ => "pg_class",
                };
                spec.sections.push(("Dependências",format!(r#"SELECT DISTINCT pg_catalog.pg_describe_object(refclassid, refobjid, refobjsubid) AS "Objeto"
FROM pg_catalog.pg_depend WHERE classid = 'pg_catalog.{catalog}'::regclass AND objid = {oid} ORDER BY 1;"#)));
                spec.sections
                    .push(("Impacto", impact::postgres(schema, obj, catalog)));
            }
            Target::Column(schema, obj, col) => {
                spec.data = Some(select(schema, obj, &quote(&col.name)));
                spec.sections.push(("Restrições", format!("SELECT c.conname AS nome, pg_catalog.pg_get_constraintdef(c.oid) AS definicao FROM pg_catalog.pg_constraint c JOIN pg_catalog.pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = ANY(c.conkey) WHERE c.conrelid = {} AND a.attname = {} ORDER BY 1;", obj.oid, literal(&col.name))));
            }
            Target::Item(g, name) if g.label == "Publicações" => {
                spec.sections.push(("Tabelas", format!("SELECT schemaname AS esquema, tablename AS tabela FROM pg_catalog.pg_publication_tables WHERE pubname = {} ORDER BY 1,2;", literal(name))));
            }
            _ => {}
        }
        spec
    }
}

pub(super) fn select(schema: &str, obj: &DbObject, projection: &str) -> String {
    format!("SELECT {projection}\nFROM {}", qualified(schema, &obj.name))
}

pub(super) fn primary_keys(obj: &DbObject) -> Vec<String> {
    obj.columns
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| c.name.clone())
        .collect()
}

pub(super) fn select_relation(schema: &str, obj: &DbObject, projection: &str) -> String {
    let mut sql = select(schema, obj, projection);
    let keys: Vec<_> = obj
        .columns
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| quote(&c.name))
        .collect();
    if !keys.is_empty() {
        sql.push_str(&format!("\nORDER BY {}", keys.join(", ")));
    }
    sql
}

impl Target<'_> {
    /// Open the same page as a double-click on this catalog entry in the tree.
    pub fn open(self, catalog: &Catalog) -> Option<Action> {
        self.inspect_for(catalog.into(), None)
    }

    #[cfg(test)]
    pub(super) fn inspect(self, page: Option<&'static str>) -> Option<Action> {
        self.inspect_for(Dialect::default(), page)
    }

    pub(super) fn inspect_for(
        self,
        dialect: Dialect,
        page: Option<&'static str>,
    ) -> Option<Action> {
        match self {
            Target::Folder(g) if g.label == "Sessões" => return Some(Action::Sessions(None)),
            Target::Item(g, name) if g.label == "Sessões" => return Some(session_item(name)),
            _ => {}
        }
        if let Target::Folder(g) = self {
            let parent = Target::Object(g.schema?, g.parent?);
            let spec = Box::new(ObjectSpec::new(dialect, parent));
            let label = spec.sections.iter().find(|(label, _)| *label == g.label)?.0;
            return Some(Action::Inspect {
                spec,
                page: Some(label),
            });
        }
        Some(Action::Inspect {
            spec: Box::new(ObjectSpec::new(dialect, self)),
            page,
        })
    }

    #[cfg(test)]
    pub(super) fn route(self, action: Action) -> Action {
        self.route_for(Dialect::default(), action)
    }

    pub(super) fn route_for(self, dialect: Dialect, mut action: Action) -> Action {
        if let Action::Change(Change { object, .. }) | Action::Maintenance { object, .. } =
            &mut action
            && let Some(Action::Inspect { spec, .. }) = self.inspect_for(dialect, None)
        {
            *object = Some(spec);
        }
        let Action::Query { title, .. } = &action else {
            return action;
        };
        let label = match title.as_str() {
            "Propriedades" | "Listar detalhes" => "Propriedades",
            "Visualizar 200 linhas" | "Visualizar valores" => "Dados",
            "Ver definição" => "DDL",
            "Ver colunas" => "Colunas",
            "Ver associações" => "Associações",
            "Listar objetos" => "Objetos",
            "Consultar valor" => "Valor atual",
            _ => return action,
        };
        self.inspect_for(dialect, Some(label)).unwrap_or(action)
    }
}

impl ObjectSpec {
    pub fn change(&self, catalog: &Catalog, rename: bool) -> Option<Action> {
        let target = self.target(catalog)?;
        let cmd =
            target
                .menu(self.dialect)
                .0
                .into_iter()
                .find_map(|entry| match entry.command {
                    Command::One(Action::Change(c)) if c.new_name.is_some() == rename => Some(c),
                    _ => None,
                })?;
        Some(target.route_for(self.dialect, Action::Change(cmd)))
    }

    pub fn renamed(&self, catalog: &Catalog, name: &str) -> Option<Box<Self>> {
        let mut spec = self.clone();
        match &mut spec.key {
            Key::Schema(old) | Key::Column(_, old) | Key::Item(_, _, old) => *old = name.into(),
            Key::Object(kind, _) if self.engine() == Engine::MySql => {
                let schema = catalog
                    .schemas
                    .iter()
                    .find(|s| Some(s.name.as_str()) == self.owner())?;
                let object = schema
                    .objects
                    .iter()
                    .find(|o| o.kind == *kind && o.name == name)?;
                return Some(Box::new(Self::new(
                    catalog.into(),
                    Target::Object(&schema.name, object),
                )));
            }
            Key::Object(..) => {}
            Key::Database => return None,
        }
        spec.refresh(catalog).then(|| Box::new(spec))
    }

    /// Reuse the same commands from the toolbar and the navigator.
    pub fn selected_item(&self, catalog: &Catalog, page: &str, name: &str) -> Option<Box<Self>> {
        let (schema, obj) = match self.target(catalog)? {
            Target::Database(_) if page == "Esquemas" => {
                return Self::created(catalog, "SCHEMA", "", name);
            }
            Target::Database(schema) if self.engine() == Engine::MySql => {
                return Self::created(catalog, mysql::child(page, false)?, schema, name);
            }
            Target::Schema(schema) => {
                let objects = &catalog.schemas.iter().find(|s| s.name == schema)?.objects;
                if page == "Objetos" && self.engine() == Engine::Oracle {
                    if !catalog.loaded(&CatalogScope::Names) {
                        return None;
                    }
                    // A package and its body share a name. Never guess which
                    // one to alter when the grid can only supply the first cell.
                    let mut named = objects.iter().filter(|o| o.name == name);
                    let first = named.next()?;
                    return named.next().is_none().then(|| {
                        Box::new(Self::new(catalog.into(), Target::Object(schema, first)))
                    });
                }
                let item = objects.iter().find(|o| {
                    o.name == name
                        && match page {
                            "Tabelas" => matches!(o.kind, Kind::Table | Kind::ForeignTable),
                            "Views" => matches!(o.kind, Kind::View | Kind::MaterializedView),
                            "Índices" => o.kind == Kind::Index,
                            "Sequências" => o.kind == Kind::Sequence,
                            label
                                if self.engine() != Engine::PostgreSql
                                    && group(o.kind).0 == label =>
                            {
                                true
                            }
                            "Objetos" => {
                                readable(o.kind) || matches!(o.kind, Kind::Index | Kind::Sequence)
                            }
                            _ => false,
                        }
                })?;
                return Some(Box::new(Self::new(
                    catalog.into(),
                    Target::Object(schema, item),
                )));
            }
            Target::Object(schema, obj)
                if matches!(self.engine(), Engine::MySql | Engine::SqlServer)
                    && page == "Parâmetros"
                    && matches!(obj.kind, Kind::Procedure | Kind::Function) =>
            {
                let param = obj
                    .sections
                    .get(page)?
                    .iter()
                    .find(|s| s.split_once(' ').is_some_and(|(_, n)| n == name))?;
                return Some(Box::new(Self::new(
                    catalog.into(),
                    Target::Item(Group::table(page, schema, obj), param),
                )));
            }
            Target::Object(schema, obj) if readable(obj.kind) || obj.kind == Kind::Package => {
                (schema, obj)
            }
            _ => return None,
        };
        let target = match page {
            "Colunas" => Target::Column(schema, obj, obj.columns.iter().find(|c| c.name == name)?),
            "Índices"
            | "Restrições"
            | "Chaves estrangeiras"
            | "Referências"
            | "Procedimentos"
            | "Triggers"
            | "Políticas"
            | "Regras"
                if obj.sections.get(page)?.iter().any(|s| s == name) =>
            {
                Target::Item(Group::table(page, schema, obj), name)
            }
            _ => return None,
        };
        let mut spec = Self::new(catalog.into(), target);
        spec.resolve_index(catalog);
        Some(Box::new(spec))
    }

    pub fn edit_table(&self, catalog: &Catalog) -> Option<Design> {
        let Target::Object(schema, obj) = self.target(catalog)? else {
            return None;
        };
        if self.engine() == Engine::Oracle {
            if obj.kind != Kind::Table {
                return None;
            }
        } else {
            obj.table_options.as_ref()?;
        }
        Some(Design::new("EDIT TABLE", Some(schema), Some(obj)))
    }

    pub fn section_design(&self, catalog: &Catalog, page: &str) -> Option<Design> {
        if self.engine() == Engine::SqlServer {
            let (schema, parent) = match self.target(catalog)? {
                Target::Schema(s) => (s, None),
                Target::Object(s, o) if o.kind == Kind::Table => (s, Some(o)),
                _ => return None,
            };
            return Some(Design::new(
                mssql::child(page, parent.is_some())?,
                Some(schema),
                parent,
            ));
        }
        if self.engine() == Engine::MySql {
            let (schema, parent) = match self.target(catalog)? {
                Target::Schema(s) | Target::Database(s) => (s, None),
                Target::Object(s, o) if o.kind == Kind::Table => (s, Some(o)),
                _ => return None,
            };
            return Some(Design::new(
                mysql::child(page, parent.is_some())?,
                Some(schema),
                parent,
            ));
        }
        if self.engine() == Engine::Oracle {
            let (schema, parent) = match self.target(catalog)? {
                Target::Schema(schema) => (schema, None),
                Target::Object(schema, obj) => (schema, Some(obj)),
                _ => return None,
            };
            let kind = oracle::child_kind(page, parent)?;
            return Some(Design::new(kind, Some(schema), parent));
        }
        let kind = match page {
            "Colunas" => "COLUMN",
            "Restrições" => "CONSTRAINT",
            "Chaves estrangeiras" => "FOREIGN KEY",
            "Índices" => "INDEX",
            "Políticas" => "POLICY",
            "Regras" => "RULE",
            "Triggers" => "TRIGGER",
            "Tabelas" => "TABLE",
            "Views" => "VIEW",
            "Sequências" => "SEQUENCE",
            "Rotinas" => "FUNCTION",
            "Esquemas" => "SCHEMA",
            _ => return None,
        };
        match self.target(catalog)? {
            Target::Object(schema, obj) if allowed_children(obj.kind).contains(&kind) => {
                Some(Design::new(kind, Some(schema), Some(obj)))
            }
            Target::Schema(schema) if SCHEMA_KINDS.contains(&kind) => {
                Some(Design::new(kind, Some(schema), None))
            }
            Target::Database(_) if kind == "SCHEMA" => Some(Design::new(kind, None, None)),
            _ => None,
        }
    }
    pub fn edit_column(&self, catalog: &Catalog, selected: Option<&str>) -> Option<Design> {
        let (schema, obj, col) = match self.target(catalog)? {
            Target::Object(s, obj) => (
                s,
                obj,
                obj.columns
                    .iter()
                    .find(|c| Some(c.name.as_str()) == selected)?,
            ),
            Target::Column(s, obj, col) => (s, obj, col),
            _ => return None,
        };
        if !matches!(obj.kind, Kind::Table | Kind::ForeignTable) {
            return None;
        }
        let mut spec = Design::new("EDIT COLUMN", Some(schema), Some(obj));
        spec.column = Some(col.clone());
        Some(spec)
    }

    pub fn created(catalog: &Catalog, kind: &str, schema: &str, name: &str) -> Option<Box<Self>> {
        let global = match kind {
            "ROLE" => Some("Papéis"),
            "PUBLICATION" => Some("Publicações"),
            "EVENT TRIGGER" => Some("Triggers de evento"),
            "SUBSCRIPTION" => Some("Assinaturas"),
            "EXTENSION" => Some("Extensões"),
            _ => None,
        };
        if let Some(label) = global {
            let item = catalog.sections.get(label)?.iter().find(|v| {
                v.as_str() == name
                    || (kind == "EXTENSION" && v.split_once(" · ").is_some_and(|(n, _)| n == name))
            })?;
            return Some(Box::new(Self::new(
                catalog.into(),
                Target::Item(Group::new(label), item),
            )));
        }
        if kind == "SCHEMA" {
            return catalog
                .schemas
                .iter()
                .find(|s| s.name == name)
                .map(|s| Box::new(Self::new(catalog.into(), Target::Schema(&s.name))));
        }
        let ns = catalog.schemas.iter().find(|s| s.name == schema)?;
        let mut matches = ns.objects.iter().filter(|o| {
            object_kind(o) == kind && o.routine_name.as_deref().unwrap_or(&o.name) == name
        });
        let obj = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(Box::new(Self::new(
            catalog.into(),
            Target::Object(schema, obj),
        )))
    }
}
