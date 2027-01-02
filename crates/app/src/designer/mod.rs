//! Each object tab owns an independent draft through submission and catalog
//! refresh. The SQL editor is optional.
mod alter;
mod alter_component;
pub(crate) mod definition;
pub(crate) mod editor;
mod fields;
mod fixed_value;
mod general;
mod mssql;
mod mysql;
mod new_table;
mod oracle;
mod properties;
mod relation;
mod sql;
mod table;
#[cfg(test)]
mod test_db;
mod types;
mod window;

use crate::model::{App, Id, Live, Output};
use alter::AlterForm;
use alter_component::ComponentForm;
use database::{Catalog, Command, DbObject, Engine, Event};
use explorer::{Design, ObjectSpec};
use general::GeneralForm;
use relation::RelationForm;
use sql::{expression, ident, literal, qualified, view_query};
use table::TableForm;
use theme::Icon;

enum Form {
    SqlServer(Box<mssql::SqlServerForm>),
    MySql(Box<mysql::MySqlForm>),
    Oracle(Box<oracle::OracleForm>),
    Properties(properties::Properties),
    Table(Box<TableForm>),
    Relation(Box<RelationForm>),
    General(Box<GeneralForm>),
    Maintenance(String),
    Change(Box<explorer::Change>),
    Alter(Box<AlterForm>),
    Component(Box<ComponentForm>),
}

struct Child {
    kind: &'static str,
    name: String,
    form: RelationForm,
}

const EXISTING_PK: &str = "Esta tabela já tem chave primária.";
const DRAFT_PK: &str =
    "Já há uma chave primária definida. Edite a chave existente para incluir mais colunas.";

fn primary_block(parent: Option<&DbObject>) -> Option<&'static str> {
    let parent = parent?;
    if parent.kind == database::ObjectKind::ForeignTable {
        Some("Uma tabela estrangeira não permite chave primária.")
    } else {
        parent
            .columns
            .iter()
            .any(|c| c.primary_key)
            .then_some(EXISTING_PK)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Draft,
    Running,
    Refreshing,
    AppliedWithoutCatalog,
    Uncertain,
}

pub(crate) struct Designer {
    spec: Design,
    source: Option<Box<ObjectSpec>>,
    schema: String,
    relation: String,
    name: String,
    form: Form,
    original_rename: Option<String>,
    children: Vec<Child>,
    child: Option<usize>,
    phase: Phase,
    preview: bool,
    first: bool,
    error: Option<String>,
    stop_requested: bool,
    instance: egui::Id,
}

impl Designer {
    pub(crate) fn new(spec: Design, instance: egui::Id) -> Self {
        Self::new_for(spec, instance, Engine::PostgreSql)
    }

    fn new_for(spec: Design, instance: egui::Id, engine: Engine) -> Self {
        let kind = spec.kind;
        let form = match kind {
            _ if engine == Engine::SqlServer => {
                Form::SqlServer(Box::new(mssql::SqlServerForm::new(&spec)))
            }
            _ if engine == Engine::MySql => Form::MySql(Box::new(mysql::MySqlForm::new(&spec))),
            _ if engine == Engine::Oracle => Form::Oracle(Box::new(oracle::OracleForm::new(&spec))),
            "EDIT TABLE" => Form::Properties(properties::Properties::new(
                spec.options.as_ref().expect("options from table catalog"),
            )),
            "TABLE" | "COLUMN" | "EDIT COLUMN" => {
                Form::Table(Box::new(TableForm::new(kind, spec.column.as_ref())))
            }
            "CONSTRAINT" | "FOREIGN KEY" | "INDEX" | "TRIGGER" | "POLICY" | "RULE" => {
                let mut form = RelationForm::new(kind);
                if let Some(column) = &spec.column {
                    form.preselect(&column.name);
                }
                Form::Relation(Box::new(form))
            }
            _ => Form::General(Box::new(GeneralForm::new(kind))),
        };
        Self {
            schema: Self::initial_schema(&spec, engine).into(),
            relation: spec.relation.clone().unwrap_or_default(),
            name: Self::initial_name(&spec).into(),
            source: None,
            spec,
            form,
            original_rename: None,
            children: Vec::new(),
            child: None,
            phase: Phase::Draft,
            preview: false,
            first: true,
            error: None,
            stop_requested: false,
            instance,
        }
    }

    fn operation(
        kind: &'static str,
        title: &'static str,
        icon: Icon,
        form: Form,
        source: Option<Box<ObjectSpec>>,
        instance: egui::Id,
    ) -> Self {
        let spec = Design {
            kind,
            title,
            icon,
            schema: None,
            relation: None,
            parent: None,
            column: None,
            options: None,
        };
        let mut draft = Self::new(spec, instance);
        if let Form::Change(change) = &form {
            draft.original_rename.clone_from(&change.new_name);
        }
        draft.form = form;
        draft.source = source;
        draft
    }

    fn initial_schema(spec: &Design, engine: Engine) -> &str {
        spec.schema
            .as_deref()
            .unwrap_or(if engine != Engine::PostgreSql {
                ""
            } else {
                "public"
            })
    }

    fn initial_name(spec: &Design) -> &str {
        match spec.kind {
            "EDIT TABLE" => spec.relation.as_deref().unwrap_or_default(),
            "EDIT COLUMN" => spec.column.as_ref().map_or("", |c| c.name.as_str()),
            _ => "",
        }
    }

    pub(crate) fn has_unsaved_changes(&self) -> bool {
        if !matches!(self.phase, Phase::Draft | Phase::Uncertain) {
            return false;
        }
        let engine = if matches!(self.form, Form::SqlServer(_)) {
            Engine::SqlServer
        } else if matches!(self.form, Form::MySql(_)) {
            Engine::MySql
        } else if matches!(self.form, Form::Oracle(_)) {
            Engine::Oracle
        } else {
            Engine::PostgreSql
        };
        self.name != Self::initial_name(&self.spec)
            || self.schema != Self::initial_schema(&self.spec, engine)
            || self.relation != self.spec.relation.as_deref().unwrap_or_default()
            || !self.children.is_empty()
            || match &self.form {
                Form::SqlServer(form) => **form != mssql::SqlServerForm::new(&self.spec),
                Form::Oracle(form) => **form != oracle::OracleForm::new(&self.spec),
                Form::MySql(form) => **form != mysql::MySqlForm::new(&self.spec),
                Form::Properties(form) => form.has_unsaved_changes(),
                Form::Table(form) => {
                    form.has_unsaved_changes(self.spec.kind, self.spec.column.as_ref())
                }
                Form::Relation(form) => form.has_unsaved_changes(
                    self.spec.kind,
                    self.spec.column.as_ref().map(|column| column.name.as_str()),
                ),
                Form::General(form) => **form != GeneralForm::new(self.spec.kind),
                Form::Change(change) => change.new_name != self.original_rename,
                Form::Maintenance(_) => false,
                Form::Alter(form) => form.has_unsaved_changes(),
                Form::Component(form) => form.has_unsaved_changes(),
            }
    }

    fn parent<'a>(&self, catalog: &'a Catalog) -> Option<&'a DbObject> {
        catalog
            .schemas
            .iter()
            .find(|s| s.name == self.schema)?
            .objects
            .iter()
            .find(|o| {
                o.name == self.relation
                    && self.spec.parent.is_none_or(|id| id == o.oid)
                    && matches!(
                        o.kind,
                        database::ObjectKind::Table
                            | database::ObjectKind::ForeignTable
                            | database::ObjectKind::MaterializedView
                    )
            })
    }
    fn columns(&self, catalog: &Catalog) -> Vec<String> {
        self.parent(catalog)
            .map(|o| o.columns.iter().map(|c| c.name.clone()).collect())
            .unwrap_or_default()
    }
    fn sql(&self, catalog: &Catalog) -> Result<String, String> {
        let k = self.spec.kind;
        if let Some(source) = self.source.as_ref() {
            let mut current = source.clone();
            if !current.refresh(catalog)
                || current.path != source.path
                || current.title != source.title
            {
                return Err(
                    "O objeto mudou ou não está disponível. Reabra a edição pelo Explorador."
                        .into(),
                );
            }
        }
        match &self.form {
            Form::Maintenance(sql) => return Ok(sql.clone()),
            Form::Change(change) => return change.sql().map_err(str::to_owned),
            Form::SqlServer(form) if catalog.engine == Engine::SqlServer => {
                return form.sql(
                    &self.spec,
                    catalog,
                    &self.schema,
                    &self.relation,
                    &self.name,
                );
            }
            Form::SqlServer(_) => return Err("Conecte ao SQL Server do rascunho.".into()),
            Form::MySql(form) if catalog.engine == Engine::MySql => {
                return form.sql(
                    &self.spec,
                    catalog,
                    &self.schema,
                    &self.relation,
                    &self.name,
                );
            }
            Form::MySql(_) => return Err("Conecte ao banco MySQL do rascunho.".into()),
            Form::Oracle(form) if catalog.engine == Engine::Oracle => {
                return form.sql(
                    &self.spec,
                    catalog,
                    &self.schema,
                    &self.relation,
                    &self.name,
                );
            }
            Form::Oracle(_) => return Err("Conecte ao serviço Oracle do rascunho.".into()),
            _ if catalog.engine != Engine::PostgreSql => {
                return Err("O rascunho pertence a outro banco.".into());
            }
            Form::Alter(form) => return form.sql(),
            Form::Component(form) => return form.sql(),
            _ => {}
        }
        ident(&self.name)?;
        if self.spec.parent.is_some() || k == "INDEX" {
            let parent = self
                .parent(catalog)
                .ok_or("Selecione uma tabela disponível na conexão.")?;
            if k == "COLUMN" && parent.columns.iter().any(|f| f.name == self.name) {
                return Err("Já existe uma coluna com esse nome.".into());
            }
            if k == "EDIT COLUMN" {
                let original = self.spec.column.as_ref().ok_or("Selecione uma coluna.")?;
                if !parent.columns.iter().any(|c| {
                    c.name == original.name
                        && c.data_type == original.data_type
                        && c.nullable == original.nullable
                        && c.primary_key == original.primary_key
                        && c.details == original.details
                }) {
                    return Err("A coluna mudou no catálogo. Reabra a edição.".into());
                }
                if self.name != original.name && parent.columns.iter().any(|c| c.name == self.name)
                {
                    return Err("Já existe uma coluna com esse nome.".into());
                }
            }
            if k == "EDIT TABLE" && self.spec.options != parent.table_options {
                return Err("As propriedades da tabela mudaram. Reabra a edição.".into());
            }
        }
        let mut sql = match &self.form {
            Form::Properties(form) => form.sql(&self.schema, &self.relation, &self.name)?,
            Form::Table(form) => {
                form.validate(catalog, self.parent(catalog))?;
                form.sql(k, &self.schema, &self.relation, &self.name)?
            }
            Form::Relation(form) => {
                if k == "CONSTRAINT"
                    && form.primary()
                    && let Some(reason) = primary_block(self.parent(catalog))
                {
                    return Err(reason.into());
                }
                form.validate(k, catalog, &self.columns(catalog))?;
                if let Some(parent) = self.parent(catalog) {
                    form.validate_virtual(k, |name| {
                        parent
                            .columns
                            .iter()
                            .any(|c| c.name == name && c.details.generated == "v")
                    })?;
                }
                form.sql(k, &self.schema, &self.relation, &self.name)?
            }
            Form::General(form) => form.sql(k, &self.schema, &self.relation, &self.name)?,
            Form::Maintenance(_)
            | Form::Change(_)
            | Form::Alter(_)
            | Form::Component(_)
            | Form::MySql(_)
            | Form::SqlServer(_)
            | Form::Oracle(_) => {
                unreachable!()
            }
        };
        if let Form::Table(table) = &self.form
            && !self.children.is_empty()
        {
            let cols = table.names();
            let mut primary = table.has_primary();
            let mut names = std::collections::HashSet::new();
            for (i, item) in self.children.iter().enumerate() {
                if item.kind == "CONSTRAINT" && item.form.primary() {
                    if primary {
                        return Err(DRAFT_PK.into());
                    }
                    primary = true;
                }
                if matches!(item.kind, "CONSTRAINT" | "FOREIGN KEY") && !names.insert(&item.name) {
                    return Err(format!("Nome de restrição repetido · {}", item.name));
                }
                let step = item
                    .form
                    .validate(item.kind, catalog, &cols)
                    .and_then(|()| {
                        item.form
                            .validate_virtual(item.kind, |name| table.is_virtual(name))
                    })
                    .and_then(|_| {
                        item.form
                            .sql(item.kind, &self.schema, &self.name, &item.name)
                    })
                    .map_err(|e| {
                        format!(
                            "{} {} · {e}",
                            Design::new(item.kind, None, None).title,
                            i + 1
                        )
                    })?;
                sql.push('\n');
                sql.push_str(&step);
            }
        }
        if sql.contains('\0') {
            return Err("Remova os caracteres nulos dos campos.".into());
        }
        Ok(sql)
    }
    fn section(&self) -> Option<&'static str> {
        Some(match self.spec.kind {
            "COLUMN" | "EDIT COLUMN" | "EDIT TABLE" => "Colunas",
            "CONSTRAINT" => "Restrições",
            "FOREIGN KEY" => "Chaves estrangeiras",
            "TRIGGER" => "Triggers",
            "POLICY" => "Políticas",
            "RULE" => "Regras",
            "INDEX" => "Índices",
            _ => return None,
        })
    }
    pub(crate) fn pending(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Refreshing)
    }
    pub(crate) fn refreshing(&self) -> bool {
        self.phase == Phase::Refreshing
    }

    pub(crate) fn catalog_failed(&mut self, error: &str) {
        self.phase = Phase::AppliedWithoutCatalog;
        self.error = Some(format!(
            "Comando aplicado. Falha ao atualizar o catálogo. {error}"
        ));
    }

    /// Providers validate selected columns and target keys against actual
    /// table descriptors. Other schemas need only a list of names and types.
    pub(crate) fn oracle_scope(&self, catalog: &Catalog) -> Option<database::CatalogScope> {
        use database::CatalogScope as Scope;
        if catalog.engine == Engine::PostgreSql {
            return None;
        }
        if !catalog.loaded(&Scope::Names) {
            return Some(Scope::Names);
        }
        if self.refreshing()
            && let Some(created) =
                ObjectSpec::created(catalog, self.spec.kind, &self.schema, &self.name)
        {
            let scope = created.scope(catalog);
            if !catalog.loaded(&scope) {
                return Some(scope);
            }
        }
        if let Some(obj) = self.parent(catalog) {
            let scope = Scope::Object(self.schema.clone(), obj.kind, obj.oid, obj.name.clone());
            if !catalog.loaded(&scope) {
                return Some(scope);
            }
        }
        if let Form::MySql(form) = &self.form {
            return form
                .target_scope(catalog, &self.schema)
                .filter(|s| !catalog.loaded(s));
        }
        if let Form::SqlServer(form) = &self.form {
            return form
                .target_scope(catalog, &self.schema)
                .filter(|s| !catalog.loaded(s));
        }
        if self.spec.kind == "FOREIGN KEY"
            && let Form::Oracle(form) = &self.form
        {
            return form.target_scope(catalog).filter(|s| !catalog.loaded(s));
        }
        if self.spec.kind == "EDIT TABLE"
            && !catalog.oracle_legacy
            && !catalog.loaded(&Scope::Sections)
        {
            return Some(Scope::Sections);
        }
        None
    }

    fn table_target<'a>(&'a self, catalog: &'a Catalog) -> Option<(&'a str, &'a DbObject)> {
        if catalog.engine == Engine::Oracle {
            return None;
        }
        let (schema, object) = match &self.form {
            Form::Properties(_) | Form::MySql(_) | Form::SqlServer(_) => {
                (self.schema.as_str(), self.parent(catalog)?)
            }
            Form::Table(_) if matches!(self.spec.kind, "COLUMN" | "EDIT COLUMN") => {
                (self.schema.as_str(), self.parent(catalog)?)
            }
            // Keep VACUUM and other maintenance commands outside this transaction.
            Form::Maintenance(sql)
                if catalog.engine != Engine::SqlServer && !sql.starts_with("TRUNCATE TABLE ") =>
            {
                return None;
            }
            Form::Change(_) | Form::Maintenance(_) => {
                match self.source.as_ref()?.target(catalog)? {
                    explorer::Target::Item(g, _)
                        if matches!(catalog.engine, Engine::MySql | Engine::SqlServer) =>
                    {
                        (g.schema?, g.parent?)
                    }
                    explorer::Target::Object(schema, object)
                    | explorer::Target::Column(schema, object, _) => (schema, object),
                    _ => return None,
                }
            }
            _ => return None,
        };
        (object.kind == database::ObjectKind::Table).then_some((schema, object))
    }

    fn apply(&mut self, live: &mut Live, tab: Id, sql: String, autocommit: bool) {
        let command = match self.table_target(&live.catalog) {
            Some((schema, object)) => Command::ApplyTableDdl {
                sql,
                schema: schema.to_owned(),
                table: object.name.clone(),
                oid: object.oid,
                column: self.spec.column.as_ref().map(|c| {
                    let expected = if live.session.engine == Engine::SqlServer {
                        dbear_mssql::column_fingerprint(c)
                    } else if live.session.engine == Engine::MySql {
                        dbear_mysql::column_fingerprint(c)
                    } else {
                        c.details.attnum
                    };
                    (c.name.clone(), expected)
                }),
            },
            None => Command::ApplyDdl(sql),
        };
        match live.send_user(tab, command, autocommit) {
            Ok(()) => {
                live.designing = Some(tab);
                self.phase = Phase::Running;
                self.error = None;
                self.stop_requested = false;
            }
            Err(err) => self.error = Some(err),
        }
    }
}

// Return true when a successful refresh should open the object after poll
// releases the mutable borrow on the connection.
pub(crate) fn receive(live: &mut Live, form: &mut Designer, event: &Event) -> bool {
    match event {
        Event::Finished(_) if form.phase == Phase::Running => {
            form.phase = Phase::Refreshing;
            if matches!(live.session.engine, Engine::MySql | Engine::Oracle) {
                live.refresh_oracle_design();
            } else if let Err(e) = live.refresh() {
                form.catalog_failed(&e);
                live.designing = None;
            }
        }
        Event::Catalog(_) if form.phase == Phase::Refreshing => {
            live.designing = None;
            return true;
        }
        Event::Error(e) => {
            if form.phase == Phase::Refreshing {
                form.catalog_failed(e);
            } else {
                form.phase = Phase::Draft;
                form.error = Some(e.clone());
            }
            live.designing = None;
        }
        Event::Disconnected(e) => {
            let (phase, prefix) = if form.phase == Phase::Refreshing {
                (
                    Phase::AppliedWithoutCatalog,
                    "Comando aplicado. Catálogo indisponível.",
                )
            } else {
                (
                    Phase::Uncertain,
                    "Resultado incerto. Verifique o banco antes de repetir.",
                )
            };
            form.phase = phase;
            form.error = Some(format!("{prefix} {e}"));
            live.designing = None;
        }
        _ => {}
    }
    false
}
