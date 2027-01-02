//! Build the menu only while it is open. SQL is generated from the catalog
//! identity of the clicked node, never from the active editor's connection.
use super::{Design, Dialect, Tree, quote};
use database::{Catalog, Column, DbObject, Engine, ObjectKind as Kind};
use egui::{Event, Id, Key, Response, Ui};
use shortcuts::Action as Binding;
use theme::Icon;

mod inspect;
mod mssql;
mod mysql;
mod oracle;
pub use inspect::{ObjectIdentity, ObjectSpec};
pub use oracle::{oracle_has_object_ddl, oracle_objects_ddl};

#[derive(Debug)]
pub enum Action {
    Admin,
    Select,
    OpenDatabase(String),
    Sessions(Option<i32>),
    InvalidObjects,
    Debug(database::debug::Target),
    Design(Box<Design>),
    Maintenance {
        title: &'static str,
        sql: String,
        object: Option<Box<ObjectSpec>>,
    },
    Backup,
    Restore,
    Edit(Box<ObjectSpec>),
    OpenScript(Box<ObjectSpec>),
    OpenFile,
    CopyProfile,
    Refresh,
    Filter(String),
    Copy(String),
    Inspect {
        spec: Box<ObjectSpec>,
        page: Option<&'static str>,
    },
    Query {
        title: String,
        sql: String,
    },
    Editor {
        title: String,
        sql: String,
        ddl: bool,
    },
    Change(Change),
}

#[derive(Debug)]
pub struct Change {
    pub object: Option<Box<ObjectSpec>>,
    pub label: &'static str,
    pub target: String,
    pub new_name: Option<String>,
    pub database: bool,
    dialect: Dialect,
    prefix: String,
    original: String,
}

impl Change {
    pub fn sql(&self) -> Result<String, &'static str> {
        let mut sql = self.prefix.clone();
        if let Some(name) = &self.new_name {
            if name.trim().is_empty() || name.contains('\0') {
                return Err("Informe o novo nome.");
            }
            if self.dialect.engine == Engine::Oracle {
                if self.dialect.oracle_legacy && name.len() > 30 {
                    return Err("Use até 30 bytes no identificador do Oracle 10g/11g.");
                }
                if name.len() > 128 || name.contains('"') {
                    return Err("Use até 128 bytes sem aspas duplas no identificador Oracle.");
                }
            } else if self.dialect.engine == Engine::SqlServer {
                if name.encode_utf16().count() > 128 || name.ends_with(' ') {
                    return Err("Use até 128 unidades UTF-16 e remova espaços finais do nome.");
                }
            } else if self.dialect.engine == Engine::MySql {
                if name.chars().count() > 64 || name.ends_with(' ') {
                    return Err("Use até 64 caracteres e remova espaços finais do nome.");
                }
            } else if name.len() > 63 {
                return Err("O nome deve ter até 63 bytes em UTF-8.");
            }
            if name == &self.original {
                return Err("Escolha um nome diferente.");
            }
            if self.dialect.engine == Engine::SqlServer {
                sql.push_str(&database::mssql_sql::literal(name));
            } else if self.dialect.engine == Engine::MySql {
                sql.push_str(&database::mysql_sql::quote_ident(name));
            } else {
                sql.push_str(&quote(name));
            }
        }
        if self.dialect.engine == Engine::PostgreSql {
            sql.push(';');
        }
        Ok(sql)
    }
}

#[derive(Clone, Copy)]
pub struct Group<'a> {
    pub label: &'a str,
    pub schema: Option<&'a str>,
    pub parent: Option<&'a DbObject>,
}

impl<'a> Group<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            schema: None,
            parent: None,
        }
    }
    pub fn schema(label: &'a str, schema: &'a str) -> Self {
        Self {
            label,
            schema: Some(schema),
            parent: None,
        }
    }
    pub fn table(label: &'a str, schema: &'a str, parent: &'a DbObject) -> Self {
        Self {
            label,
            schema: Some(schema),
            parent: Some(parent),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Target<'a> {
    Database(&'a str),
    Schema(&'a str),
    Object(&'a str, &'a DbObject),
    Column(&'a str, &'a DbObject, &'a Column),
    Folder(Group<'a>),
    Item(Group<'a>, &'a str),
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote(schema), quote(name))
}

pub(crate) fn literal(s: &str) -> String {
    format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}

fn readable(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Table | Kind::View | Kind::MaterializedView | Kind::ForeignTable
    )
}

fn preview(schema: &str, obj: &DbObject) -> Action {
    Action::Query {
        title: "Visualizar 200 linhas".into(),
        sql: format!(
            "SELECT *\nFROM {}\nLIMIT 200;",
            qualified(schema, &obj.name)
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    None,
    Copy,
    Bound(Binding),
}

struct Entry {
    icon: Icon,
    title: &'static str,
    shortcut: Shortcut,
    command: Command,
}
enum Command {
    One(Action),
    // Build the inspector and its DDL query only when the user opens the script.
    OpenScript,
    Sub(Menu),
    Divider,
}
#[derive(Default)]
struct Menu(Vec<Entry>);

impl Menu {
    fn add(&mut self, icon: Icon, title: &'static str, shortcut: Shortcut, action: Action) {
        self.0.push(Entry {
            icon,
            title,
            shortcut,
            command: Command::One(action),
        });
    }
    fn sub(&mut self, icon: Icon, title: &'static str, items: Menu) {
        if !items.0.is_empty() {
            self.0.push(Entry {
                icon,
                title,
                shortcut: Shortcut::None,
                command: Command::Sub(items),
            });
        }
    }
    fn divider(&mut self) {
        self.0.push(Entry {
            icon: Icon::List,
            title: "",
            shortcut: Shortcut::None,
            command: Command::Divider,
        });
    }
    fn query(&mut self, icon: Icon, label: &'static str, sql: impl Into<String>) {
        let key = if label == "Propriedades" {
            Shortcut::Bound(Binding::ExplorerProperties)
        } else {
            Shortcut::None
        };
        self.add(
            icon,
            label,
            key,
            Action::Query {
                title: label.into(),
                sql: sql.into(),
            },
        );
    }
    fn properties(&mut self, target: Target<'_>, sql: impl Into<String>) {
        self.query(Icon::Info, "Propriedades", sql);
        if let Some(sql) = crate::ddl::query(target) {
            self.open_script();
            self.query(Icon::FileCode, "Ver definição", sql);
        }
    }
    fn open_script(&mut self) {
        self.0.push(Entry {
            icon: Icon::FileCode,
            title: "Abrir script",
            shortcut: Shortcut::Bound(Binding::ExplorerOpenScript),
            command: Command::OpenScript,
        });
    }
    fn script(&mut self, icon: Icon, label: &'static str, sql: impl Into<String>, ddl: bool) {
        self.add(
            icon,
            label,
            Shortcut::None,
            if ddl {
                Action::Maintenance {
                    object: None,
                    title: label,
                    sql: sql.into(),
                }
            } else {
                Action::Editor {
                    title: label.into(),
                    sql: sql.into(),
                    ddl,
                }
            },
        );
    }
    fn change(
        &mut self,
        name: &str,
        target: &str,
        rename: Option<String>,
        drop_sql: String,
        database: bool,
    ) {
        self.change_for(Dialect::default(), name, target, rename, drop_sql, database);
    }
    fn change_for(
        &mut self,
        dialect: Dialect,
        name: &str,
        target: &str,
        rename: Option<String>,
        drop_sql: String,
        database: bool,
    ) {
        self.divider();
        if let Some(prefix) = rename {
            self.add(
                Icon::Pencil,
                "Renomear…",
                Shortcut::Bound(Binding::ExplorerRename),
                Action::Change(Change {
                    dialect,
                    object: None,
                    label: "Renomear",
                    target: target.into(),
                    prefix,
                    original: name.into(),
                    new_name: Some(name.into()),
                    database,
                }),
            );
        }
        self.add(
            Icon::Trash2,
            "Excluir…",
            Shortcut::Bound(Binding::ExplorerDelete),
            Action::Change(Change {
                dialect,
                object: None,
                label: "Excluir",
                target: target.into(),
                prefix: drop_sql,
                original: name.into(),
                new_name: None,
                database,
            }),
        );
    }
    fn ddl(&mut self, kind: &str, name: &str, target: &str) {
        self.change(
            name,
            target,
            Some(format!("ALTER {kind} {target} RENAME TO ")),
            format!("DROP {kind} {target}"),
            kind == "DATABASE",
        );
    }
    fn common(&mut self, name: &str, full: Option<&str>, info: Option<String>) {
        self.divider();
        let mut filter = Menu::default();
        filter.add(
            Icon::Search,
            "Buscar objetos",
            Shortcut::Bound(Binding::ExplorerSearch),
            Action::Filter(String::new()),
        );
        if !name.is_empty() {
            filter.add(
                Icon::Filter,
                "Filtrar por este nome",
                Shortcut::None,
                Action::Filter(name.into()),
            );
        }
        self.sub(Icon::Filter, "Filtro", filter);
        self.add(
            Icon::Copy,
            "Copiar nome",
            Shortcut::Copy,
            Action::Copy(name.into()),
        );
        if let Some(q) = full {
            self.add(
                Icon::Clipboard,
                "Copiar nome qualificado",
                Shortcut::None,
                Action::Copy(q.into()),
            );
        }
        if let Some(s) = info {
            self.add(
                Icon::FileText,
                "Copiar informações",
                Shortcut::Bound(Binding::ExplorerCopySql),
                Action::Copy(s),
            );
        }
    }
    fn create(&mut self, group: Group<'_>, kinds: &[&'static str]) {
        let mut children = Menu::default();
        for &kind in kinds {
            let design = Design::new(kind, group.schema, group.parent);
            children.add(
                design.icon,
                design.title,
                Shortcut::None,
                Action::Design(Box::new(design)),
            );
        }
        self.sub(Icon::Plus, "Criar", children);
    }
}

const SCHEMA_KINDS: &[&str] = &[
    "TABLE",
    "FOREIGN TABLE",
    "VIEW",
    "MATERIALIZED VIEW",
    "INDEX",
    "FUNCTION",
    "PROCEDURE",
    "SEQUENCE",
    "TYPE",
    "AGGREGATE",
];
const TABLE_KINDS: &[&str] = &[
    "COLUMN",
    "INDEX",
    "CONSTRAINT",
    "FOREIGN KEY",
    "TRIGGER",
    "POLICY",
    "RULE",
    "PUBLICATION",
];
const DATABASE_KINDS: &[&str] = &[
    "DATABASE",
    "SCHEMA",
    "EVENT TRIGGER",
    "PUBLICATION",
    "SUBSCRIPTION",
    "EXTENSION",
    "ROLE",
];
const LOCKS: &str = "SELECT pid, locktype, relation::regclass, mode, granted\nFROM pg_catalog.pg_locks\nWHERE database = (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database()) ORDER BY pid;";
const SIZES: &str = "SELECT schemaname, relname, pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(relid)) AS tamanho\nFROM pg_catalog.pg_stat_user_tables\nWHERE schemaname = current_schema()\nORDER BY pg_catalog.pg_total_relation_size(relid) DESC;";

fn database_menu(menu: &mut Menu, name: &str) {
    menu.create(Group::new(""), DATABASE_KINDS);
    menu.properties(Target::Database(name),
        r#"SELECT datname AS "Banco", pg_catalog.pg_get_userbyid(datdba) AS "Proprietário",
       pg_catalog.pg_encoding_to_char(encoding) AS "Codificação", datcollate AS "Collation", datctype AS "LC_CTYPE",
       pg_catalog.pg_size_pretty(pg_catalog.pg_database_size(oid)) AS "Tamanho",
       datconnlimit AS "Limite de conexões", oid AS "OID"
FROM pg_catalog.pg_database WHERE datname = current_database();"#);
    let mut tools = Menu::default();
    tools.query(Icon::ChartColumn, "Tamanho das tabelas", SIZES);
    tools.add(
        Icon::ChartColumn,
        "Central DBA…",
        Shortcut::None,
        Action::Admin,
    );
    tools.add(
        Icon::Users,
        "Gerenciador de sessões",
        Shortcut::None,
        Action::Sessions(None),
    );
    tools.query(Icon::KeyRound, "Bloqueios", LOCKS);
    tools.query(
        Icon::Settings,
        "Parâmetros do servidor",
        "SELECT name, setting, unit, category, source FROM pg_catalog.pg_settings ORDER BY name;",
    );
    tools.divider();
    let mut maintenance = Menu::default();
    maintenance.script(Icon::Wrench, "Analisar", "ANALYZE VERBOSE;", true);
    maintenance.script(Icon::Wrench, "Vacuum", "VACUUM (VERBOSE);", true);
    maintenance.script(
        Icon::Wrench,
        "Vacuum e análise",
        "VACUUM (ANALYZE, VERBOSE);",
        true,
    );
    maintenance.script(
        Icon::RefreshCw,
        "Reindexar",
        format!("REINDEX (VERBOSE) DATABASE {};", quote(name)),
        true,
    );
    tools.sub(Icon::Wrench, "Manutenção de todo o banco", maintenance);
    tools.divider();
    tools.add(
        Icon::DatabaseBackup,
        "Gerar backup…",
        Shortcut::None,
        Action::Backup,
    );
    tools.add(
        Icon::ArchiveRestore,
        "Restaurar backup…",
        Shortcut::None,
        Action::Restore,
    );
    menu.sub(Icon::Wrench, "Ferramentas", tools);
    menu.divider();
    menu.add(
        Icon::Search,
        "Buscar objetos",
        Shortcut::Bound(Binding::ExplorerSearch),
        Action::Filter(String::new()),
    );
    menu.add(
        Icon::Copy,
        "Copiar nome",
        Shortcut::Copy,
        Action::Copy(name.into()),
    );
    menu.add(
        Icon::FileText,
        "Copiar informações",
        Shortcut::Bound(Binding::ExplorerCopySql),
        Action::CopyProfile,
    );
    menu.ddl("DATABASE", name, &quote(name));
}

fn schema_menu(menu: &mut Menu, name: &str) {
    let q = quote(name);
    let literal = literal(name);
    menu.create(Group::schema("", name), SCHEMA_KINDS);
    menu.properties(Target::Schema(name),format!(r#"SELECT nspname AS "Esquema", pg_catalog.pg_get_userbyid(nspowner) AS "Proprietário",
       nspacl AS "Permissões", pg_catalog.obj_description(oid, 'pg_namespace') AS "Comentário", oid AS "OID"
FROM pg_catalog.pg_namespace WHERE nspname = {literal};"#));
    menu.query(Icon::Table2,"Listar objetos",format!(r#"SELECT c.relname AS "Nome", CASE c.relkind
           WHEN 'r' THEN 'Tabela' WHEN 'p' THEN 'Tabela particionada' WHEN 'f' THEN 'Tabela estrangeira'
           WHEN 'v' THEN 'View' WHEN 'm' THEN 'View materializada' WHEN 'S' THEN 'Sequência'
           WHEN 'c' THEN 'Tipo composto' ELSE 'Índice' END AS "Tipo",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Proprietário", pg_catalog.obj_description(c.oid, 'pg_class') AS "Comentário"
FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = {literal} ORDER BY c.relname;"#));
    menu.common(name, Some(&q), None);
    menu.ddl("SCHEMA", name, &q);
}

fn inspector_actions(menu: &mut Menu, target: Target<'_>, dialect: Dialect) {
    let Some(Action::Inspect { spec, .. }) = target.inspect_for(dialect, None) else {
        return;
    };
    if spec.sections.is_empty() {
        return;
    }
    menu.add(
        Icon::Info,
        "Propriedades",
        Shortcut::Bound(Binding::ExplorerProperties),
        Action::Inspect {
            spec: spec.clone(),
            page: None,
        },
    );
    if spec.has_script() {
        menu.open_script();
        menu.add(
            Icon::FileCode,
            "Ver definição",
            Shortcut::None,
            Action::Inspect {
                spec: spec.clone(),
                page: Some("DDL"),
            },
        );
    }
    if spec.data.is_some() {
        menu.add(
            Icon::Rows3,
            "Visualizar 200 linhas",
            Shortcut::None,
            Action::Inspect {
                spec: spec.clone(),
                page: Some("Dados"),
            },
        );
    }
    if spec.diagram.is_some() {
        menu.add(
            Icon::Network,
            "Diagrama",
            Shortcut::None,
            Action::Inspect {
                spec,
                page: Some("Diagrama"),
            },
        );
    }
}

fn dml_scripts(menu: &mut Menu, obj: &DbObject, q: &str, ident: fn(&str) -> String) {
    let mut scripts = Menu::default();
    let columns = obj
        .columns
        .iter()
        .map(|c| ident(&c.name))
        .collect::<Vec<_>>();
    let mut fields = obj
        .columns
        .iter()
        .filter(|c| {
            c.details.generated.is_empty()
                && !c.details.identity.contains("auto_increment")
                && !c.details.identity.starts_with("IDENTITY(")
        })
        .peekable();
    let projection = if columns.is_empty() {
        "*".into()
    } else {
        columns.join(", ")
    };
    scripts.script(
        Icon::SquareTerminal,
        "SELECT",
        format!("SELECT {projection}\nFROM {q};"),
        false,
    );
    if obj.kind == Kind::Table && fields.peek().is_some() {
        let fields = fields.map(|c| ident(&c.name)).collect::<Vec<_>>();
        let args = (1..=fields.len())
            .map(|i| format!(":valor{i}"))
            .collect::<Vec<_>>();
        scripts.script(
            Icon::SquareTerminal,
            "INSERT",
            format!(
                "INSERT INTO {q} ({})\nVALUES ({});",
                fields.join(", "),
                args.join(", ")
            ),
            false,
        );
        let assignments = fields
            .iter()
            .zip(args)
            .map(|(f, v)| format!("{f} = {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let key = obj
            .columns
            .iter()
            .filter(|c| c.primary_key)
            .enumerate()
            .map(|(i, c)| format!("{} = :chave{}", ident(&c.name), i + 1))
            .collect::<Vec<_>>()
            .join(" AND ");
        let filter = if key.is_empty() {
            "1 = 0".to_owned()
        } else {
            key
        };
        scripts.script(
            Icon::SquareTerminal,
            "UPDATE",
            format!("UPDATE {q}\nSET {assignments}\nWHERE {filter};"),
            false,
        );
        scripts.script(
            Icon::SquareTerminal,
            "DELETE",
            format!("DELETE FROM {q}\nWHERE {filter};"),
            false,
        );
    }
    menu.sub(Icon::FileCode, "Gerar SQL", scripts);
}

fn object_kind(o: &DbObject) -> &'static str {
    match o.kind {
        Kind::Table => "TABLE",
        Kind::ForeignTable => "FOREIGN TABLE",
        Kind::View => "VIEW",
        Kind::MaterializedView => "MATERIALIZED VIEW",
        Kind::Index => "INDEX",
        Kind::Function => "FUNCTION",
        Kind::Procedure => "PROCEDURE",
        Kind::Sequence => "SEQUENCE",
        Kind::DataType if o.is_domain => "DOMAIN",
        Kind::DataType => "TYPE",
        Kind::Aggregate => "AGGREGATE",
        Kind::Package => "PACKAGE",
        Kind::PackageBody => "PACKAGE BODY",
        Kind::Synonym => "SYNONYM",
        Kind::Trigger => "TRIGGER",
        Kind::Event => "EVENT",
    }
}

fn allowed_children(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Table => TABLE_KINDS,
        Kind::ForeignTable => &["COLUMN", "CONSTRAINT", "TRIGGER"],
        Kind::MaterializedView => &["INDEX"],
        _ => &[],
    }
}

fn debug_action(menu: &mut Menu, schema: &str, obj: &DbObject) {
    menu.add(
        Icon::Bug,
        "Depurar…",
        Shortcut::None,
        Action::Debug(database::debug::Target {
            oid: obj.oid,
            schema: schema.into(),
            name: obj.routine_name.as_ref().unwrap_or(&obj.name).clone(),
            kind: obj.kind,
        }),
    );
}

fn object_menu(menu: &mut Menu, schema: &str, obj: &DbObject) {
    let oid = crate::ddl::scoped_oid(schema, obj);
    let name = obj.routine_name.as_deref().unwrap_or(&obj.name);
    let q = qualified(schema, name);
    let kind = object_kind(obj);
    let group = Group::table("", schema, obj);
    if matches!(obj.kind, Kind::Function | Kind::Procedure) {
        debug_action(menu, schema, obj);
    }
    if readable(obj.kind) {
        menu.add(
            Icon::Rows3,
            "Visualizar 200 linhas",
            Shortcut::None,
            preview(schema, obj),
        );
        menu.query(
            Icon::Hash,
            "Contar linhas",
            format!("SELECT count(*) AS total FROM {q};"),
        );
        menu.create(group, allowed_children(obj.kind));
        if obj.table_options.is_some() {
            menu.add(
                Icon::Pencil,
                "Editar tabela…",
                Shortcut::None,
                Action::Design(Box::new(Design::new("EDIT TABLE", Some(schema), Some(obj)))),
            );
        }
    }
    let properties = match obj.kind {
        Kind::DataType => format!(
            r#"SELECT typname AS "Nome", CASE typtype WHEN 'd' THEN 'Domínio' WHEN 'e' THEN 'Enum'
       WHEN 'c' THEN 'Composto' WHEN 'r' THEN 'Intervalo' WHEN 'm' THEN 'Multi-intervalo' ELSE 'Base' END AS "Tipo",
       pg_catalog.pg_get_userbyid(typowner) AS "Proprietário",
       pg_catalog.obj_description(oid, 'pg_type') AS "Comentário", oid AS "OID"
FROM pg_catalog.pg_type WHERE oid = {oid};"#
        ),
        Kind::Function | Kind::Procedure | Kind::Aggregate => format!(
            r#"SELECT p.proname AS "Nome", pg_catalog.pg_get_function_identity_arguments(p.oid) AS "Argumentos",
       pg_catalog.pg_get_function_result(p.oid) AS "Retorno", l.lanname AS "Linguagem",
       CASE WHEN p.prosecdef THEN 'Definidor' ELSE 'Invocador' END AS "Segurança",
       pg_catalog.pg_get_userbyid(p.proowner) AS "Proprietário",
       pg_catalog.obj_description(p.oid, 'pg_proc') AS "Comentário", p.oid AS "OID"
FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_language l ON l.oid = p.prolang WHERE p.oid = {oid};"#
        ),
        Kind::Sequence => format!(
            r#"SELECT sequencename AS "Sequência", sequenceowner AS "Proprietário", data_type AS "Tipo",
       start_value AS "Início", min_value AS "Mínimo", max_value AS "Máximo", increment_by AS "Incremento",
       CASE WHEN cycle THEN 'Sim' ELSE 'Não' END AS "Cíclica", cache_size AS "Cache", last_value AS "Último valor"
FROM pg_catalog.pg_sequences WHERE schemaname = {} AND sequencename = {};"#,
            literal(schema),
            literal(name)
        ),
        Kind::Index => format!(
            r#"SELECT c.relname AS "Índice", i.indrelid::regclass AS "Tabela", am.amname AS "Método",
       CASE WHEN i.indisunique THEN 'Sim' ELSE 'Não' END AS "Único",
       CASE WHEN i.indisprimary THEN 'Sim' ELSE 'Não' END AS "Chave primária",
       CASE WHEN i.indisvalid THEN 'Sim' ELSE 'Não' END AS "Válido",
       pg_catalog.pg_get_expr(i.indpred, i.indrelid) AS "Predicado",
       pg_catalog.pg_get_userbyid(c.relowner) AS "Proprietário", c.oid AS "OID"
FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid=i.indexrelid
JOIN pg_catalog.pg_am am ON am.oid=c.relam WHERE i.indexrelid={oid};"#
        ),
        _ => crate::relation::summary(schema, obj),
    };
    menu.properties(Target::Object(schema, obj), properties);
    let mut tools = Menu::default();
    match obj.kind {
        Kind::MaterializedView => {
            tools.script(
                Icon::RefreshCw,
                "Atualizar dados",
                format!("REFRESH MATERIALIZED VIEW {q};"),
                true,
            );
        }
        Kind::View
        | Kind::Function
        | Kind::Procedure
        | Kind::Aggregate
        | Kind::Package
        | Kind::PackageBody
        | Kind::Synonym
        | Kind::Trigger
        | Kind::Event => {}
        Kind::Index => {
            tools.script(
                Icon::Wrench,
                "Reindexar",
                format!("REINDEX (VERBOSE) INDEX {q};"),
                true,
            );
        }
        Kind::DataType => {
            menu.query(Icon::List,"Valores e atributos",format!("SELECT enumlabel FROM pg_catalog.pg_enum WHERE enumtypid = {oid} ORDER BY enumsortorder;\nSELECT attname, pg_catalog.format_type(atttypid, atttypmod) AS tipo FROM pg_catalog.pg_attribute\nWHERE attrelid = (SELECT typrelid FROM pg_catalog.pg_type WHERE oid = {oid}) AND attnum > 0 AND NOT attisdropped ORDER BY attnum;"));
        }
        Kind::Sequence => {
            menu.query(
                Icon::Hash,
                "Consultar valor",
                format!("SELECT last_value, is_called FROM {q};"),
            );
            tools.script(
                Icon::RefreshCw,
                "Reiniciar sequência",
                format!("ALTER SEQUENCE {q} RESTART;"),
                true,
            );
        }
        Kind::Table | Kind::ForeignTable => {
            menu.query(Icon::Columns2, "Ver colunas", columns(&oid, None));
            tools.script(
                Icon::Wrench,
                "Analisar",
                format!("ANALYZE VERBOSE {q};"),
                true,
            );
            if obj.kind == Kind::Table {
                tools.script(
                    Icon::Wrench,
                    "Vacuum",
                    format!("VACUUM (VERBOSE) {q};"),
                    true,
                );
                tools.script(
                    Icon::Wrench,
                    "Vacuum e análise",
                    format!("VACUUM (ANALYZE, VERBOSE) {q};"),
                    true,
                );
                tools.script(
                    Icon::RefreshCw,
                    "Reindexar",
                    format!("REINDEX (VERBOSE) TABLE {q};"),
                    true,
                );
                tools.script(
                    Icon::Trash2,
                    "Esvaziar tabela",
                    format!("TRUNCATE TABLE ONLY {q};"),
                    true,
                );
            }
        }
    }
    if readable(obj.kind) {
        let mut scripts = Menu::default();
        let names = obj
            .columns
            .iter()
            .map(|c| quote(&c.name))
            .collect::<Vec<_>>();
        let fields = if names.is_empty() {
            "*".into()
        } else {
            names.join(", ")
        };
        scripts.script(
            Icon::Code,
            "SELECT",
            format!("SELECT {fields}\nFROM {q}\nLIMIT 200;"),
            false,
        );
        if matches!(obj.kind, Kind::Table | Kind::ForeignTable) && !names.is_empty() {
            let defaults = vec!["DEFAULT"; names.len()].join(", ");
            scripts.script(
                Icon::Plus,
                "INSERT",
                format!("INSERT INTO {q} ({fields})\nVALUES ({defaults});"),
                false,
            );
            let assignments = names
                .iter()
                .map(|n| format!("{n} = {n}"))
                .collect::<Vec<_>>()
                .join(",\n    ");
            scripts.script(
                Icon::Pencil,
                "UPDATE",
                format!("UPDATE {q}\nSET {assignments}\nWHERE FALSE;"),
                false,
            );
            scripts.script(
                Icon::Trash2,
                "DELETE",
                format!("DELETE FROM {q}\nWHERE FALSE;"),
                false,
            );
        }
        menu.sub(Icon::FileCode, "Gerar SQL", scripts);
    }
    menu.sub(Icon::Wrench, "Ferramentas", tools);
    let full = match &obj.routine_args {
        Some(args) => format!("{q}({args})"),
        None => q,
    };
    let mut info = format!("{kind} {full}\nOID {}", obj.oid);
    if let Some(size) = &obj.size {
        info.push_str(&format!("\nTamanho · {size}"));
    }
    for col in &obj.columns {
        info.push_str(&format!("\n{} {}", quote(&col.name), col.data_type));
    }
    menu.common(name, Some(&full), Some(info));
    if obj.routine_name.is_none() || obj.routine_args.is_some() {
        menu.ddl(kind, name, &full);
    }
}

fn columns(oid: &str, col: Option<&str>) -> String {
    let condition = col.map_or(String::new(), |c| {
        format!(" AND a.attname = {}", literal(c))
    });
    format!(
        r#"SELECT a.attname AS "Coluna", pg_catalog.format_type(a.atttypid, a.atttypmod) AS "Tipo",
       CASE WHEN a.attnotnull THEN 'Sim' ELSE 'Não' END AS "Obrigatória",
       pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS "Padrão ou expressão",
       pg_catalog.col_description(a.attrelid, a.attnum) AS "Comentário", a.attnum AS "Posição"
FROM pg_catalog.pg_attribute a
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE a.attrelid = {oid} AND a.attnum > 0 AND NOT a.attisdropped{condition}
ORDER BY a.attnum;"#
    )
}

fn column_menu(menu: &mut Menu, schema: &str, obj: &DbObject, col: &Column) {
    let parent = qualified(schema, &obj.name);
    let name = quote(&col.name);
    let full = format!("{parent}.{name}");
    menu.properties(
        Target::Column(schema, obj, col),
        columns(&crate::ddl::scoped_oid(schema, obj), Some(&col.name)),
    );
    menu.query(
        Icon::Eye,
        "Visualizar valores",
        format!("SELECT {name} FROM {parent} LIMIT 200;"),
    );
    menu.query(
        Icon::List,
        "Valores distintos",
        format!("SELECT DISTINCT {name} FROM {parent} LIMIT 200;"),
    );
    menu.query(
        Icon::Hash,
        "Contar valores nulos",
        format!("SELECT count(*) AS nulos FROM {parent} WHERE {name} IS NULL;"),
    );
    if matches!(obj.kind, Kind::Table | Kind::MaterializedView) {
        let mut spec = Design::new("INDEX", Some(schema), Some(obj));
        spec.column = Some(col.clone());
        menu.add(
            Icon::Plus,
            "Criar índice",
            Shortcut::None,
            Action::Design(Box::new(spec)),
        );
    }
    if obj.kind == Kind::Table {
        for kind in ["CONSTRAINT", "FOREIGN KEY"] {
            let mut spec = Design::new(kind, Some(schema), Some(obj));
            spec.column = Some(col.clone());
            menu.add(
                Icon::KeyRound,
                if kind == "CONSTRAINT" {
                    "Criar restrição"
                } else {
                    "Criar chave estrangeira"
                },
                Shortcut::None,
                Action::Design(Box::new(spec)),
            );
        }
    }
    if matches!(obj.kind, Kind::Table | Kind::ForeignTable) {
        let mut spec = Design::new("EDIT COLUMN", Some(schema), Some(obj));
        spec.column = Some(col.clone());
        menu.add(
            Icon::Pencil,
            "Editar coluna…",
            Shortcut::None,
            Action::Design(Box::new(spec)),
        );
    }
    let alter = format!("ALTER {} {parent}", object_kind(obj));
    if matches!(obj.kind, Kind::Table | Kind::ForeignTable) && !col.primary_key {
        let op = if col.nullable { "SET" } else { "DROP" };
        menu.script(
            Icon::Wrench,
            if col.nullable {
                "Definir NOT NULL"
            } else {
                "Remover NOT NULL"
            },
            format!("{alter} ALTER COLUMN {name} {op} NOT NULL;"),
            true,
        );
    }
    menu.common(
        &col.name,
        Some(&full),
        Some(format!("{full} · {}", col.data_type)),
    );
    let rename = format!("{alter} RENAME COLUMN {name} TO ");
    if matches!(obj.kind, Kind::Table | Kind::ForeignTable) {
        menu.change(
            &col.name,
            &full,
            Some(rename),
            format!("{alter} DROP COLUMN {name}"),
            false,
        );
    } else {
        menu.add(
            Icon::Pencil,
            "Renomear…",
            Shortcut::Bound(Binding::ExplorerRename),
            Action::Change(Change {
                dialect: Dialect::default(),
                object: None,
                label: "Renomear",
                target: full,
                new_name: Some(col.name.clone()),
                database: false,
                prefix: rename,
                original: col.name.clone(),
            }),
        );
    }
}

fn folder_menu(menu: &mut Menu, group: Group<'_>) {
    let kinds: &[&str] = match group.label {
        "Bancos de dados" => &["DATABASE"],
        "Esquemas" => &["SCHEMA"],
        "Tabelas" => &["TABLE"],
        "Tabelas estrangeiras" => &["FOREIGN TABLE"],
        "Views" => &["VIEW"],
        "Views materializadas" => &["MATERIALIZED VIEW"],
        "Índices" => &["INDEX"],
        "Funções" => &["FUNCTION"],
        "Procedures" => &["PROCEDURE"],
        "Sequências" => &["SEQUENCE"],
        "Tipos de dados" => &["TYPE"],
        "Funções agregadas" => &["AGGREGATE"],
        "Papéis" => &["ROLE"],
        "Publicações" => &["PUBLICATION"],
        "Assinaturas" => &["SUBSCRIPTION"],
        "Extensões" => &["EXTENSION"],
        "Triggers de evento" => &["EVENT TRIGGER"],
        "Colunas" => &["COLUMN"],
        "Restrições" => &["CONSTRAINT"],
        "Chaves estrangeiras" => &["FOREIGN KEY"],
        "Políticas" => &["POLICY"],
        "Regras" => &["RULE"],
        "Triggers" => &["TRIGGER"],
        _ => &[],
    };
    if group
        .parent
        .is_none_or(|obj| kinds.iter().all(|k| allowed_children(obj.kind).contains(k)))
    {
        menu.create(group, kinds);
    }
    if let (Some(schema), Some(obj)) = (group.schema, group.parent) {
        let oid = crate::ddl::scoped_oid(schema, obj);
        let sql = match group.label {
            "Colunas" => columns(&oid, None),
            "Índices" => format!(
                "SELECT pg_catalog.pg_get_indexdef(indexrelid) AS definicao FROM pg_catalog.pg_index WHERE indrelid = {oid};"
            ),
            "Restrições" | "Chaves estrangeiras" | "Referências" => {
                let cond = match group.label {
                    "Referências" => format!(
                        "confrelid = {oid} AND contype = 'f' AND connamespace = (SELECT oid FROM pg_catalog.pg_namespace WHERE nspname = {})",
                        literal(schema)
                    ),
                    "Chaves estrangeiras" => format!("conrelid = {oid} AND contype = 'f'"),
                    _ => format!("conrelid = {oid} AND contype <> 'f'"),
                };
                format!(
                    "SELECT conrelid::regclass AS tabela, conname, pg_catalog.pg_get_constraintdef(oid) AS definicao FROM pg_catalog.pg_constraint WHERE {cond};"
                )
            }
            "Triggers" => format!(
                "SELECT tgname, pg_catalog.pg_get_triggerdef(oid) FROM pg_catalog.pg_trigger WHERE tgrelid = {oid} AND NOT tgisinternal;"
            ),
            "Políticas" => format!(
                "SELECT polname, polcmd, pg_catalog.pg_get_expr(polqual, polrelid) AS condicao FROM pg_catalog.pg_policy WHERE polrelid = {oid};"
            ),
            "Regras" => format!(
                "SELECT rulename, pg_catalog.pg_get_ruledef(oid) FROM pg_catalog.pg_rewrite WHERE ev_class = {oid} AND rulename <> '_RETURN';"
            ),
            _ => String::new(),
        };
        if !sql.is_empty() {
            menu.query(Icon::List, "Listar detalhes", sql);
        }
    } else {
        match group.label {
            "Administrar"|"Sessões"=>menu.add(Icon::Users, "Gerenciador de sessões", Shortcut::None, Action::Sessions(None)),
            "Bloqueios"=>menu.query(Icon::KeyRound,"Bloqueios",LOCKS),
            "Armazenamento"=>menu.query(Icon::ChartColumn,"Tamanho das tabelas",SIZES),
            "Esquemas"=>menu.query(Icon::List,"Listar esquemas","SELECT schema_name, schema_owner FROM information_schema.schemata WHERE schema_name = current_schema();"),
            "Bancos de dados"=>menu.query(Icon::Database,"Listar bancos","SELECT datname, pg_catalog.pg_get_userbyid(datdba) AS proprietario, datallowconn FROM pg_catalog.pg_database ORDER BY 1;"),
            "Extensões"=>menu.query(Icon::List,"Extensões disponíveis","SELECT name, default_version, installed_version, comment FROM pg_catalog.pg_available_extensions ORDER BY 1;"),
            "Papéis"=>menu.query(Icon::Users,"Listar papéis","SELECT rolname, rolcanlogin, rolsuper, rolcreatedb, rolcreaterole FROM pg_catalog.pg_roles ORDER BY 1;"),
            "Informações do sistema"=>menu.query(Icon::Info,"Propriedades","SELECT current_database(), current_user, pg_catalog.version(), pg_catalog.inet_server_addr(), pg_catalog.inet_server_port();"),
            _=>{}
        }
    }
    menu.add(
        Icon::Search,
        "Buscar objetos",
        Shortcut::Bound(Binding::ExplorerSearch),
        Action::Filter(String::new()),
    );
}

fn item_menu(menu: &mut Menu, group: Group<'_>, name: &str) {
    if group.label == "Sessões" {
        menu.add(
            Icon::Users,
            "Abrir sessão",
            Shortcut::Bound(Binding::ExplorerProperties),
            session_item(name),
        );
        menu.common(name, None, None);
        return;
    }
    let q = quote(name);
    let val = literal(name);
    if let (Some(schema), Some(obj)) = (group.schema, group.parent) {
        let parent = qualified(schema, &obj.name);
        let oid = crate::ddl::scoped_oid(schema, obj);
        let mut change = None;
        let sql = match group.label {
            "Índices" => {
                let index = qualified(schema, name);
                menu.properties(Target::Item(group, name),format!("SELECT pg_catalog.pg_get_indexdef(i.indexrelid) AS definicao FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid=i.indexrelid WHERE i.indrelid={oid} AND c.relname={val};"));
                menu.common(name, Some(&index), None);
                menu.ddl("INDEX", name, &index);
                return;
            }
            "Restrições" | "Chaves estrangeiras" => {
                let alter = format!("ALTER {} {parent}", object_kind(obj));
                change = Some((
                    format!("ALTER TABLE {parent} RENAME CONSTRAINT {q} TO "),
                    format!("{alter} DROP CONSTRAINT {q}"),
                ));
                format!(
                    "SELECT conname, pg_catalog.pg_get_constraintdef(oid) AS definicao FROM pg_catalog.pg_constraint WHERE conrelid={oid} AND conname={val};"
                )
            }
            "Triggers" | "Políticas" | "Regras" => {
                if group.label == "Triggers" && obj.kind != Kind::View {
                    for (label, op) in [
                        ("Ativar trigger", "ENABLE"),
                        ("Desativar trigger", "DISABLE"),
                    ] {
                        menu.script(
                            Icon::DatabaseZap,
                            label,
                            format!("ALTER TABLE {parent} {op} TRIGGER {q};"),
                            true,
                        );
                    }
                }
                let (kind, sql) = match group.label {
                    "Triggers" => (
                        "TRIGGER",
                        format!(
                            "SELECT pg_catalog.pg_get_triggerdef(oid) AS definicao FROM pg_catalog.pg_trigger WHERE tgrelid={oid} AND tgname={val};"
                        ),
                    ),
                    "Políticas" => (
                        "POLICY",
                        format!(
                            "SELECT * FROM pg_catalog.pg_policies WHERE schemaname={} AND tablename={} AND policyname={val};",
                            literal(schema),
                            literal(&obj.name)
                        ),
                    ),
                    _ => (
                        "RULE",
                        format!(
                            "SELECT pg_catalog.pg_get_ruledef(oid) AS definicao FROM pg_catalog.pg_rewrite WHERE ev_class={oid} AND rulename={val};"
                        ),
                    ),
                };
                change = Some((
                    format!("ALTER {kind} {q} ON {parent} RENAME TO "),
                    format!("DROP {kind} {q} ON {parent}"),
                ));
                sql
            }
            _ => format!(
                "SELECT conrelid::regclass AS tabela, conname, pg_catalog.pg_get_constraintdef(oid) AS definicao FROM pg_catalog.pg_constraint WHERE confrelid={oid} AND conrelid::regclass::text || ' · ' || conname = {val};"
            ),
        };
        menu.properties(Target::Item(group, name), sql);
        menu.common(name, None, Some(format!("{parent} · {name}")));
        if let Some((rename, drop)) = change {
            menu.change(name, &format!("{parent} · {q}"), Some(rename), drop, false);
        }
        return;
    }

    let sql=match group.label {
        "Papéis"=>format!(r#"SELECT rolname AS "Papel", CASE WHEN rolsuper THEN 'Sim' ELSE 'Não' END AS "Superusuário",
       CASE WHEN rolcreatedb THEN 'Sim' ELSE 'Não' END AS "Cria bancos",
       CASE WHEN rolcreaterole THEN 'Sim' ELSE 'Não' END AS "Cria papéis",
       CASE WHEN rolcanlogin THEN 'Sim' ELSE 'Não' END AS "Login",
       rolconnlimit AS "Limite de conexões", rolvaliduntil AS "Validade"
FROM pg_catalog.pg_roles WHERE rolname={val};"#),
        "Extensões"=>format!("SELECT extname, extversion, extnamespace::regnamespace AS esquema, pg_catalog.pg_get_userbyid(extowner) AS proprietario FROM pg_catalog.pg_extension WHERE extname || ' · ' || extversion={val};"),
        "Publicações"=>format!("SELECT * FROM pg_catalog.pg_publication WHERE pubname={val};"),
        "Assinaturas"=>format!("SELECT * FROM pg_catalog.pg_stat_subscription WHERE subname={val};"),
        "Triggers de evento"=>format!("SELECT * FROM pg_catalog.pg_event_trigger WHERE evtname={val};"),
        "Servidores estrangeiros"=>format!("SELECT srvname, srvtype, srvversion, pg_catalog.pg_get_userbyid(srvowner) AS proprietario FROM pg_catalog.pg_foreign_server WHERE srvname={val};"),
        "Espaços de tabelas"=>format!("SELECT spcname, pg_catalog.pg_get_userbyid(spcowner) AS proprietario FROM pg_catalog.pg_tablespace WHERE spcname={val};"),
        "Bloqueios"=>format!("SELECT pid, relation::regclass, mode, granted, pg_catalog.pg_blocking_pids(pid) AS bloqueadores FROM pg_catalog.pg_locks WHERE pid::text=pg_catalog.split_part({val}, ' · ', 1) AND mode=pg_catalog.split_part({val}, ' · ', 2);"),
        _=>"SELECT current_database(), current_user, pg_catalog.version(), pg_catalog.inet_server_addr(), pg_catalog.inet_server_port();".into(),
    };
    menu.properties(Target::Item(group, name), sql);
    if group.label == "Papéis" {
        menu.query(Icon::Shield,"Ver associações",format!("SELECT pg_catalog.pg_get_userbyid(roleid) AS papel, admin_option FROM pg_catalog.pg_auth_members WHERE member = (SELECT oid FROM pg_catalog.pg_roles WHERE rolname={val});"));
    }
    menu.common(name, None, None);
    match group.label {
        "Papéis" if !name.starts_with("pg_") => menu.ddl("ROLE", name, &q),
        "Publicações" => menu.ddl("PUBLICATION", name, &q),
        "Assinaturas" => menu.ddl("SUBSCRIPTION", name, &q),
        "Servidores estrangeiros" => menu.ddl("SERVER", name, &q),
        "Espaços de tabelas" if !name.starts_with("pg_") => menu.ddl("TABLESPACE", name, &q),
        "Extensões" => {
            if let Some((ext, version)) = name.split_once(" · ")
                && !version.contains(" · ")
            {
                let q = quote(ext);
                menu.change(ext, &q, None, format!("DROP EXTENSION {q}"), false);
            }
        }
        "Triggers de evento" => menu.ddl("EVENT TRIGGER", name, &q),
        _ => {}
    }
}

fn session_item(name: &str) -> Action {
    let pid = name.split(" · ").next().and_then(|s| s.parse::<i32>().ok());
    Action::Sessions(pid.filter(|pid| *pid > 0))
}

fn build(target: Target<'_>) -> Menu {
    let mut menu = Menu::default();
    if matches!(target, Target::Database(_) | Target::Schema(_)) {
        let mut editor = Menu::default();
        editor.script(Icon::SquarePlus, "Nova consulta SQL", "", false);
        editor.add(
            Icon::FolderOpen,
            "Abrir arquivo SQL…",
            Shortcut::Bound(Binding::OpenFile),
            Action::OpenFile,
        );
        menu.sub(Icon::SquareTerminal, "Editor SQL", editor);
    } else {
        menu.script(Icon::SquareTerminal, "Nova consulta SQL", "", false);
    }
    match target {
        Target::Database(name) => database_menu(&mut menu, name),
        Target::Schema(name) => schema_menu(&mut menu, name),
        Target::Object(schema, obj) => object_menu(&mut menu, schema, obj),
        Target::Column(schema, obj, col) => column_menu(&mut menu, schema, obj, col),
        Target::Folder(group) => folder_menu(&mut menu, group),
        Target::Item(group, name) => item_menu(&mut menu, group, name),
    }
    menu.divider();
    menu.add(
        Icon::RefreshCw,
        "Atualizar",
        Shortcut::Bound(Binding::Refresh),
        Action::Refresh,
    );
    menu
}

impl Menu {
    fn shortcut(self, key: Shortcut, target: Target<'_>, dialect: Dialect) -> Option<Action> {
        // Restrict keyboard commands to entries offered for this object and dialect.
        self.0.into_iter().find_map(|entry| match entry.command {
            Command::Sub(sub) => sub.shortcut(key, target, dialect),
            Command::One(action) if entry.shortcut == key => Some(action),
            Command::OpenScript if entry.shortcut == key => target.script_action(dialect),
            _ => None,
        })
    }

    fn show(self, ui: &mut Ui, target: Target<'_>, dialect: Dialect, action: &mut Option<Action>) {
        ui.set_min_width(217.);
        ui.spacing_mut().item_spacing = egui::vec2(6., 2.);
        ui.spacing_mut().interact_size.y = 21.;
        let p = ui::palette(ui);
        let keys = shortcuts::bindings(ui.ctx());
        for entry in self.0 {
            let danger = entry.title == "Excluir…";
            let hint = match entry.shortcut {
                Shortcut::None => "",
                Shortcut::Copy => "Ctrl+C",
                Shortcut::Bound(key) => keys.hint(key),
            };
            let label = (
                theme::icon(entry.icon, 14., if danger { p.danger } else { p.muted }),
                egui::RichText::new(entry.title).size(13.).color(if danger {
                    p.danger
                } else {
                    p.text
                }),
            );
            match entry.command {
                Command::Divider => {
                    ui.separator();
                }
                Command::Sub(sub) => {
                    ui.menu_button(label, |ui| sub.show(ui, target, dialect, action));
                }
                Command::OpenScript => {
                    if ui
                        .add(egui::Button::new(label).shortcut_text(hint))
                        .clicked()
                    {
                        *action = target.script_action(dialect);
                        ui.close();
                    }
                }
                Command::One(cmd) => {
                    let mut resp = ui.add(egui::Button::new(label).shortcut_text(hint));
                    if let Action::Editor { sql, .. } = &cmd
                        && !sql.is_empty()
                    {
                        resp = resp.on_hover_text("Abre o SQL no editor para revisar e executar.");
                    }
                    if resp.clicked() {
                        *action = Some(cmd);
                        ui.close();
                    }
                }
            }
        }
    }
}

impl Target<'_> {
    fn script_action(self, dialect: Dialect) -> Option<Action> {
        let Action::Inspect { spec, .. } = self.inspect_for(dialect, None)? else {
            return None;
        };
        spec.has_script().then_some(Action::OpenScript(spec))
    }

    fn menu(self, dialect: Dialect) -> Menu {
        match dialect.engine {
            Engine::PostgreSql => build(self),
            Engine::Oracle => oracle::build(self, dialect),
            Engine::SqlServer => mssql::build(self, dialect),
            Engine::MySql => mysql::build(self, dialect),
        }
    }

    fn show_menu(self, dialect: Dialect, ui: &mut Ui, action: &mut Option<Action>) {
        self.menu(dialect).show(ui, self, dialect, action);
        if dialect.engine != Engine::PostgreSql {
            return;
        }
        // Construct the inspector only when clicked. Building a menu is also
        // how ObjectSpec discovers read-only sections for non-relation objects.
        let editable = match self {
            Target::Database(_) | Target::Schema(_) => true,
            Target::Object(_, obj) => {
                obj.table_options.is_none()
                    && obj.kind != Kind::Table
                    && (obj.routine_name.is_none() || obj.routine_args.is_some())
            }
            Target::Item(group, name) => match group.label {
                "Papéis" | "Espaços de tabelas" => !name.starts_with("pg_"),
                "Publicações"
                | "Assinaturas"
                | "Triggers de evento"
                | "Extensões"
                | "Servidores estrangeiros"
                | "Índices"
                | "Triggers"
                | "Regras"
                | "Políticas"
                | "Restrições"
                | "Chaves estrangeiras" => true,
                _ => false,
            },
            _ => false,
        };
        if editable
            && ui
                .button((
                    theme::icon(Icon::Pencil, 14., ui::palette(ui).muted),
                    "Editar propriedades",
                ))
                .clicked()
            && let Some(Action::Inspect { spec, .. }) = self.inspect_for(dialect, None)
        {
            *action = Some(Action::Edit(spec));
            ui.close();
        }
    }
}

impl Tree {
    fn waiting_details(&mut self, target: Target<'_>, catalog: &Catalog) -> bool {
        if let Target::Object(schema, obj) = target
            && super::projection::expandable(obj.kind)
        {
            let scope = super::projection::details(schema, obj);
            if !catalog.loaded(&scope) {
                self.menu_request = Some(scope);
                return true;
            }
        }
        false
    }

    pub(super) fn context(
        &mut self,
        source: &Ui,
        resp: &Response,
        key: Id,
        target: Target<'_>,
        catalog: &Catalog,
    ) {
        let mut requested = None;
        if resp.clicked() || resp.secondary_clicked() {
            self.selected = Some(key);
            self.action = Some(Action::Select);
            resp.request_focus();
        }
        // Both pointer buttons select the row before opening its menu.
        // Only that row can own a popup or receive keyboard commands.
        if self.selected != Some(key) {
            return;
        }
        self.focus_id = Some(resp.id);
        let popup = egui::Popup::context_menu(resp).id(Id::unique((self.scope, key)));
        if resp.enabled()
            && resp.has_focus()
            && !egui::Popup::is_any_open(source.ctx())
            && source.memory(|m| m.top_modal_layer().is_none())
        {
            let ctx = source.ctx();
            let shortcut = if let Some(action) =
                shortcuts::bindings(ctx).consume_group(ctx, shortcuts::Group::Explorer)
            {
                Shortcut::Bound(action)
            } else if self.pending_copy == Some(key) {
                Shortcut::Bound(Binding::ExplorerCopySql)
            } else if ctx.input(|i| i.events.contains(&Event::Copy)) {
                Shortcut::Copy
            } else {
                Shortcut::None
            };
            if shortcut == Shortcut::Bound(Binding::ExplorerProperties) {
                requested = target.inspect_for(self.dialect, Some("Propriedades"));
            } else if ctx.input(|i| i.events.iter().any(|e| {
                matches!(e, Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none())
            })) {
                requested = target.inspect_for(self.dialect, None);
            } else if shortcut == Shortcut::Bound(Binding::ExplorerCopySql)
                && self.waiting_details(target, catalog)
            {
                self.pending_copy = Some(key);
            } else if shortcut != Shortcut::None {
                requested = target.menu(self.dialect).shortcut(shortcut, target, self.dialect);
            }
        }
        if resp.double_clicked() {
            requested = target.inspect_for(self.dialect, None);
        }
        // Generators, in particular the Oracle legacy projection, must see
        // real columns even if the object has never been expanded.
        popup.show(|ui| {
            ui.set_style(source.style().clone());
            egui::menu::menu_style(ui.style_mut());
            if self.waiting_details(target, catalog) {
                ui.label("Detalhes pendentes");
            } else {
                target.show_menu(self.dialect, ui, &mut requested);
            }
        });
        if let Some(action) = requested {
            self.action = Some(target.route_for(self.dialect, action));
        }
    }
}

#[cfg(test)]
mod native;

#[cfg(test)]
mod tests {
    use super::*;

    fn command(menu: Menu, title: &str) -> Command {
        menu.0
            .into_iter()
            .find(|e| e.title == title)
            .unwrap()
            .command
    }

    fn find(menu: Menu, title: &str) -> Action {
        let Command::One(action) = command(menu, title) else {
            panic!("expected menu action")
        };
        action
    }

    #[test]
    fn rename_quotes_names_and_rejects_invalid_input() {
        let Action::Change(mut change) = find(build(Target::Schema("a\"b")), "Renomear…") else {
            panic!()
        };
        assert!(change.sql().is_err());
        for name in [String::new(), "x\0y".into(), "á".repeat(32)] {
            change.new_name = Some(name);
            assert!(change.sql().is_err());
        }
        change.new_name = Some("x\"; DROP SCHEMA public; --".into());
        assert_eq!(
            change.sql().unwrap(),
            r#"ALTER SCHEMA "a""b" RENAME TO "x""; DROP SCHEMA public; --";"#
        );
    }

    #[test]
    fn active_database_changes_are_for_another_session() {
        for label in ["Renomear…", "Excluir…"] {
            let Action::Change(change) = find(build(Target::Database("loja")), label) else {
                panic!()
            };
            assert!(change.database);
        }
    }

    #[test]
    fn database_tools_route_to_maintenance_and_backup_forms() {
        let name = r#"Loja "Sul""#;
        let target = Target::Database(name);
        let tool = |title: &str| {
            let Command::Sub(tools) = command(build(target), "Ferramentas") else {
                panic!("missing database tools")
            };
            if ["Analisar", "Vacuum", "Vacuum e análise", "Reindexar"].contains(&title) {
                let Command::Sub(group) = command(tools, "Manutenção de todo o banco") else {
                    panic!("missing database maintenance")
                };
                target.route(find(group, title))
            } else {
                target.route(find(tools, title))
            }
        };
        let Action::Maintenance {
            sql,
            object: Some(spec),
            ..
        } = tool("Reindexar")
        else {
            panic!("expected a confirmation in the database tab")
        };
        assert_eq!(sql, r#"REINDEX (VERBOSE) DATABASE "Loja ""Sul""";"#);
        assert!(
            matches!(tool("Analisar"), Action::Maintenance { sql, .. } if sql == "ANALYZE VERBOSE;")
        );
        assert!(
            matches!(tool("Vacuum"), Action::Maintenance { sql, .. } if sql == "VACUUM (VERBOSE);")
        );
        assert!(
            matches!(tool("Vacuum e análise"), Action::Maintenance { sql, .. } if sql == "VACUUM (ANALYZE, VERBOSE);")
        );
        assert_eq!(spec.title, name);
        assert!(matches!(tool("Gerar backup…"), Action::Backup));
        assert!(matches!(tool("Restaurar backup…"), Action::Restore));
        assert!(matches!(
            tool("Gerenciador de sessões"),
            Action::Sessions(None)
        ));
    }

    #[test]
    fn session_tree_and_context_menu_open_the_same_monitor() {
        let group = Group::new("Sessões");
        let folder = Target::Folder(group);
        for page in [None, Some("Propriedades")] {
            assert!(matches!(folder.inspect(page), Some(Action::Sessions(None))));
            let item = Target::Item(group, "123 · monitor · idle");
            assert!(matches!(
                item.inspect(page),
                Some(Action::Sessions(Some(123)))
            ));
            assert!(matches!(
                find(build(item), "Abrir sessão"),
                Action::Sessions(Some(123))
            ));
        }
        assert!(matches!(
            find(build(folder), "Gerenciador de sessões"),
            Action::Sessions(None)
        ));
        assert!(matches!(
            session_item("indisponível"),
            Action::Sessions(None)
        ));
    }

    #[test]
    fn folder_opens_the_designer_in_the_selected_schema() {
        let menu = build(Target::Folder(Group::schema("Tabelas", "a.b")));
        let Command::Sub(children) = command(menu, "Criar") else {
            panic!()
        };
        assert_eq!(children.0.len(), 1);
        assert!(
            matches!(&children.0[0].command, Command::One(Action::Design(d)) if d.kind=="TABLE" && d.schema.as_deref()==Some("a.b"))
        );
    }
}
