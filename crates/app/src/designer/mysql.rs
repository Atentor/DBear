//! Every save is a single DDL statement. MySQL automatically commits DDL,
//! so never emulate replacement of a routine or a trigger with DROP + CREATE.
use super::{
    Catalog, DbObject, Design,
    sql::{expression_for, view_query_for},
    window::{field, section},
};
use database::{
    Column, ObjectKind,
    mysql_sql::{self, literal, quote_ident},
};
use egui::{ComboBox, TextEdit, Ui};
use sqlparser::{dialect::MySqlDialect, parser::Parser, tokenizer::Token};

type Sql = Result<String, String>;
fn id(text: &str) -> Sql {
    if text.trim().is_empty()
        || text.ends_with(' ')
        || text.chars().count() > 64
        || text.contains('\0')
    {
        return Err("Informe um nome de até 64 caracteres sem espaços finais.".into());
    }
    Ok(quote_ident(text))
}
fn qualified(schema: &str, name: &str) -> Sql {
    Ok(format!("{}.{}", id(schema)?, id(name)?))
}
fn expression(text: &str) -> Sql {
    expression_for(&MySqlDialect {}, text)
}
fn choice(ui: &mut Ui, label: &str, current: &mut &'static str, values: &[&'static str]) {
    field(ui, label, |ui| {
        ComboBox::from_id_salt(label)
            .width(ui.available_width())
            .selected_text(*current)
            .show_ui(ui, |ui| {
                for &s in values {
                    ui.selectable_value(current, s, s);
                }
            });
    });
}
fn input(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    field(ui, label, |ui| {
        ui.add(
            TextEdit::singleline(value)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        );
    });
}
fn table<'a>(catalog: &'a Catalog, schema: &str, name: &str) -> Option<&'a DbObject> {
    catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)?
        .objects
        .iter()
        .find(|o| o.kind == ObjectKind::Table && o.name == name)
}
fn column_list(table: &DbObject, selected: &[String]) -> Sql {
    if selected.is_empty() {
        return Err("Selecione uma ou mais colunas.".into());
    }
    if !selected
        .iter()
        .all(|name| table.columns.iter().any(|c| &c.name == name))
    {
        return Err("Uma das colunas mudou. Selecione as colunas novamente.".into());
    }
    Ok(selected
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Vec<_>>()
        .join(", "))
}
fn columns(ui: &mut Ui, label: &str, t: Option<&DbObject>, selected: &mut Vec<String>) {
    section(ui, label);
    let Some(t) = t else {
        ui.weak("Escolha a tabela para listar as colunas.");
        return;
    };
    ui.push_id(label, |ui| {
        ui.horizontal_wrapped(|ui| {
            for col in &t.columns {
                let mut checked = selected.contains(&col.name);
                if ui.checkbox(&mut checked, &col.name).changed() {
                    if checked {
                        selected.push(col.name.clone())
                    } else {
                        selected.retain(|n| *n != col.name)
                    }
                }
            }
        });
        if !selected.is_empty() {
            ui.weak(format!("Ordem de seleção · {}", selected.join(", ")));
        }
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Field {
    name: String,
    data_type: String,
    primary: bool,
    auto: bool,
    nullable: bool,
    default: String,
    comment: String,
    collation: String,
    generated: String,
    stored: bool,
    on_update: String,
    invisible: bool,
}
impl Default for Field {
    fn default() -> Self {
        Self {
            name: String::new(),
            data_type: "VARCHAR(255)".into(),
            primary: false,
            auto: false,
            nullable: true,
            default: String::new(),
            comment: String::new(),
            collation: String::new(),
            generated: String::new(),
            stored: false,
            on_update: String::new(),
            invisible: false,
        }
    }
}
impl Field {
    fn existing(col: &Column) -> Self {
        let extra = col.details.identity.to_ascii_lowercase();
        let default = col
            .details
            .default_sql
            .as_deref()
            .map(|v| {
                if extra.contains("default_generated") || col.details.type_name == "bit" {
                    v.to_string()
                } else {
                    literal(v)
                }
            })
            .unwrap_or_default();
        Self {
            name: col.name.clone(),
            data_type: col.data_type.clone(),
            primary: col.primary_key,
            auto: extra.contains("auto_increment"),
            nullable: col.nullable,
            default,
            comment: col.details.comment.clone(),
            collation: col.details.type_schema.clone(),
            generated: col.details.generated.clone(),
            stored: extra.contains("stored generated"),
            on_update: extra
                .split_once("on update ")
                .and_then(|(_, v)| v.split_ascii_whitespace().next())
                .unwrap_or_default()
                .into(),
            invisible: extra.contains("invisible"),
        }
    }

    fn sql(&self, name: &str) -> Sql {
        let ty = self.data_type.trim();
        let mut parser = Parser::new(&MySqlDialect {})
            .with_recursion_limit(20)
            .try_with_sql(ty)
            .map_err(|_| "Confira o tipo da coluna.")?;
        parser
            .parse_data_type()
            .map_err(|_| "Confira o tipo da coluna.")?;
        if parser.peek_token().token != Token::EOF
            || mysql_sql::tokens(ty).any(|(k, _)| k == mysql_sql::Kind::Comment)
        {
            return Err("Informe apenas o tipo da coluna, incluindo tamanho ou precisão.".into());
        }
        let mut sql = format!("{} {ty}", id(name)?);
        if !self.collation.is_empty() {
            sql.push_str(&format!(" COLLATE {}", id(&self.collation)?));
        }
        if !self.generated.trim().is_empty() {
            if self.auto || !self.default.trim().is_empty() || !self.on_update.trim().is_empty() {
                return Err(
                    "A coluna gerada não admite AUTO_INCREMENT, DEFAULT ou ON UPDATE.".into(),
                );
            }
            sql.push_str(&format!(
                " GENERATED ALWAYS AS ({}) {}",
                expression(&self.generated)?,
                if self.stored { "STORED" } else { "VIRTUAL" }
            ));
        }
        if self.primary || self.auto || !self.nullable {
            sql.push_str(" NOT NULL")
        } else {
            sql.push_str(" NULL")
        }
        if !self.default.trim().is_empty() {
            sql.push_str(&format!(" DEFAULT {}", expression(&self.default)?));
        }
        if !self.on_update.trim().is_empty() {
            sql.push_str(&format!(" ON UPDATE {}", expression(&self.on_update)?));
        }
        if self.auto {
            sql.push_str(" AUTO_INCREMENT")
        }
        if self.invisible {
            sql.push_str(" INVISIBLE")
        }
        if !self.comment.is_empty() {
            sql.push_str(&format!(" COMMENT {}", literal(&self.comment)))
        }
        Ok(sql)
    }

    fn show(&mut self, ui: &mut Ui, kind: &str, version: u32) {
        if kind == "TABLE" {
            input(ui, "Nome da coluna", &mut self.name, "Ex. cliente_id")
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 115.).max(100.);
            ui.allocate_ui(egui::vec2(width, 0.), |ui| {
                input(ui, "Tipo MySQL", &mut self.data_type, "Ex. DECIMAL(12,2)");
            });
            field(ui, "Tipos", |ui| {
                ComboBox::from_id_salt("field-type")
                    .width(98.)
                    .selected_text("Escolher")
                    .show_ui(ui, |ui| {
                        for t in [
                            "INT",
                            "BIGINT",
                            "BIGINT UNSIGNED",
                            "SMALLINT",
                            "TINYINT",
                            "BOOLEAN",
                            "BIT(1)",
                            "DECIMAL(12,2)",
                            "FLOAT",
                            "DOUBLE",
                            "DATE",
                            "TIME",
                            "DATETIME",
                            "TIMESTAMP",
                            "YEAR",
                            "CHAR(1)",
                            "VARCHAR(255)",
                            "TEXT",
                            "LONGTEXT",
                            "VARBINARY(255)",
                            "BLOB",
                            "LONGBLOB",
                            "JSON",
                            "ENUM('A','B')",
                            "SET('A','B')",
                            "GEOMETRY",
                            "POINT",
                        ] {
                            if ui
                                .selectable_label(self.data_type.eq_ignore_ascii_case(t), t)
                                .clicked()
                            {
                                self.data_type = t.into()
                            }
                        }
                    });
            });
        });
        ui.horizontal_wrapped(|ui| {
            if kind != "EDIT COLUMN" {
                ui.checkbox(&mut self.primary, "Primary key");
            }
            ui.checkbox(&mut self.auto, "AUTO_INCREMENT");
            ui.add_enabled_ui(!self.auto && !self.primary, |ui| {
                ui.checkbox(&mut self.nullable, "Aceita NULL");
            });
            if version >= 80023 {
                ui.checkbox(&mut self.invisible, "Invisível");
            }
        });
        input(
            ui,
            "Padrão SQL",
            &mut self.default,
            "Ex. 0, 'ativo' ou CURRENT_TIMESTAMP",
        );
        ui.collapsing("Expressão gerada, collation e comentário", |ui| {
            input(
                ui,
                "Expressão gerada",
                &mut self.generated,
                "Ex. quantidade * valor",
            );
            if !self.generated.is_empty() {
                ui.checkbox(&mut self.stored, "Armazenada (STORED)");
            }
            input(
                ui,
                "ON UPDATE",
                &mut self.on_update,
                "Ex. CURRENT_TIMESTAMP",
            );
            input(ui, "Collation", &mut self.collation, "Padrão da tabela");
            input(ui, "Comentário", &mut self.comment, "");
        });
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct MySqlForm {
    fields: Vec<Field>,
    pub(super) selected: Vec<String>,
    target: String,
    references: Vec<String>,
    mode: &'static str,
    timing: &'static str,
    on_delete: &'static str,
    on_update: &'static str,
    source: String,
    comment: String,
}

impl MySqlForm {
    pub(super) fn target_scope(
        &self,
        catalog: &Catalog,
        schema: &str,
    ) -> Option<database::CatalogScope> {
        let t = table(catalog, schema, &self.target)?;
        Some(database::CatalogScope::Object(
            schema.into(),
            t.kind,
            t.oid,
            t.name.clone(),
        ))
    }
    pub(super) fn new(spec: &Design) -> Self {
        let mode = match spec.kind {
            "TRIGGER" => "INSERT",
            "INDEX" => "INDEX",
            "CONSTRAINT" => "UNIQUE",
            "TABLE" => "InnoDB",
            "EDIT TABLE" => "Comentário",
            _ => "",
        };
        let source = match spec.kind {
            "VIEW" => "SELECT 1 AS id",
            "FUNCTION" => "(valor INT) RETURNS INT\nDETERMINISTIC NO SQL\nRETURN valor",
            "PROCEDURE" => "(IN valor INT)\nBEGIN\n  SELECT valor;\nEND",
            "TRIGGER" => "BEGIN\n  SET @instante = CURRENT_TIMESTAMP;\nEND",
            "EVENT" => "ON SCHEDULE EVERY 1 DAY\nDISABLE\nDO SELECT 1",
            _ => "",
        };
        let initial = match spec.kind {
            "TABLE" => Field {
                name: "id".into(),
                data_type: "BIGINT".into(),
                primary: true,
                auto: true,
                nullable: false,
                ..Default::default()
            },
            _ => spec
                .column
                .as_ref()
                .map(Field::existing)
                .unwrap_or_default(),
        };
        Self {
            fields: vec![initial],
            selected: vec![],
            target: String::new(),
            references: vec![],
            mode,
            timing: "BEFORE",
            on_delete: "RESTRICT",
            on_update: "RESTRICT",
            source: source.into(),
            comment: spec
                .options
                .as_ref()
                .map(|s| s.comment.clone())
                .unwrap_or_default(),
        }
    }

    pub(super) fn sql(
        &self,
        spec: &Design,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Sql {
        let kind = spec.kind;
        let n = id(name)?;
        if kind == "DATABASE" {
            return Ok(format!("CREATE DATABASE {n} CHARACTER SET utf8mb4"));
        }
        if !catalog.schemas.iter().any(|s| s.name == schema) {
            return Err("Escolha um banco MySQL disponível.".into());
        }
        let q = qualified(schema, name)?;
        let parent = || {
            table(catalog, schema, relation)
                .filter(|p| spec.parent.is_none_or(|oid| p.oid == oid))
                .ok_or("Selecione uma tabela disponível.")
        };
        let source = self.source.trim();
        let sql = match kind {
            "TABLE" => {
                let mut definitions = Vec::new();
                let mut keys = Vec::new();
                let mut names = std::collections::HashSet::new();
                let mut auto = false;
                for f in &self.fields {
                    if !names.insert(f.name.to_lowercase()) {
                        return Err("Há colunas com o mesmo nome.".into());
                    }
                    if f.auto {
                        if auto || !f.primary || !keys.is_empty() {
                            return Err(
                                "Use AUTO_INCREMENT apenas na primeira coluna da chave primária."
                                    .into(),
                            );
                        }
                        auto = true;
                    }
                    definitions.push(f.sql(&f.name)?);
                    if f.primary {
                        keys.push(id(&f.name)?)
                    }
                }
                if !keys.is_empty() {
                    definitions.push(format!("PRIMARY KEY ({})", keys.join(", ")))
                }
                let comment = if self.comment.is_empty() {
                    String::new()
                } else {
                    format!(" COMMENT={}", literal(&self.comment))
                };
                format!(
                    "CREATE TABLE {q} (\n  {}\n) ENGINE={} DEFAULT CHARSET=utf8mb4{comment}",
                    definitions.join(",\n  "),
                    self.mode
                )
            }
            "VIEW" => format!(
                "CREATE VIEW {q} AS\n{}",
                view_query_for(&MySqlDialect {}, source)?
            ),
            "FUNCTION" | "PROCEDURE" | "EVENT" => {
                if source.is_empty() {
                    return Err("Informe a definição SQL.".into());
                }
                format!("CREATE {kind} {q} {source}")
            }
            _ => {
                let p = parent()?;
                let t = qualified(schema, relation)?;
                let alter = format!("ALTER TABLE {t}");
                match kind {
                    "EDIT TABLE" => {
                        if spec.options != p.table_options {
                            return Err(
                                "As propriedades da tabela mudaram. Reabra o formulário.".into()
                            );
                        }
                        match self.mode {
                            "Comentário" => {
                                format!("{alter} COMMENT = {}", literal(&self.comment))
                            }
                            "AUTO_INCREMENT" => format!(
                                "{alter} AUTO_INCREMENT = {}",
                                source
                                    .parse::<u64>()
                                    .map_err(|_| "Informe o próximo número.")?
                            ),
                            engine => format!("{alter} ENGINE = {engine}"),
                        }
                    }
                    "COLUMN" | "EDIT COLUMN" => {
                        let f = &self.fields[0];
                        let def = f.sql(name)?;
                        if kind == "COLUMN" {
                            if p.columns.iter().any(|c| c.name.eq_ignore_ascii_case(name)) {
                                return Err("A coluna já existe.".into());
                            }
                            if f.primary && p.columns.iter().any(|c| c.primary_key) {
                                return Err(super::EXISTING_PK.into());
                            }
                            let pk = if f.primary { " PRIMARY KEY" } else { "" };
                            format!("{alter} ADD COLUMN {def}{pk}")
                        } else {
                            let original = spec.column.as_ref().ok_or("Selecione a coluna.")?;
                            if !p.columns.iter().any(|c| {
                                c.name == original.name
                                    && c.details == original.details
                                    && c.data_type == original.data_type
                                    && c.nullable == original.nullable
                                    && c.primary_key == original.primary_key
                            }) {
                                return Err("A coluna mudou. Reabra a edição.".into());
                            }
                            format!("{alter} MODIFY COLUMN {def}")
                        }
                    }
                    "INDEX" => {
                        let fields = column_list(p, &self.selected)?;
                        let ty = self.mode;
                        format!("CREATE {ty} {n} ON {t} ({fields})")
                    }
                    "CONSTRAINT" => {
                        let def = match self.mode {
                            "CHECK" => format!("CHECK ({})", expression(source)?),
                            "PRIMARY KEY" if p.columns.iter().any(|c| c.primary_key) => {
                                return Err(super::EXISTING_PK.into());
                            }
                            ty => format!("{ty} ({})", column_list(p, &self.selected)?),
                        };
                        format!("{alter} ADD CONSTRAINT {n} {def}")
                    }
                    "FOREIGN KEY" => {
                        let fields = column_list(p, &self.selected)?;
                        let other = table(catalog, schema, &self.target)
                            .ok_or("Escolha a tabela de destino.")?;
                        let refs = column_list(other, &self.references)?;
                        if self.selected.len() != self.references.len() {
                            return Err(
                                "Selecione o mesmo número de colunas na origem e no destino."
                                    .into(),
                            );
                        }
                        let target = qualified(schema, &self.target)?;
                        format!(
                            "{alter} ADD CONSTRAINT {n} FOREIGN KEY ({fields})\nREFERENCES {target} ({refs}) ON DELETE {} ON UPDATE {}",
                            self.on_delete, self.on_update
                        )
                    }
                    "TRIGGER" => {
                        if source.is_empty() {
                            return Err("Informe o corpo da trigger.".into());
                        }
                        format!(
                            "CREATE TRIGGER {q} {} {} ON {t}\nFOR EACH ROW\n{source}",
                            self.timing, self.mode
                        )
                    }
                    _ => return Err("Operação indisponível para o MySQL.".into()),
                }
            }
        };
        if sql.contains('\0')
            || mysql_sql::checked_statements(&sql)?.len() != 1
            || mysql_sql::tokens(&sql)
                .any(|(kind, part)| kind == mysql_sql::Kind::Comment && part.starts_with("/*!"))
        {
            return Err(
                "Use somente uma instrução MySQL, sem DELIMITER ou comentários executáveis.".into(),
            );
        }
        Ok(sql)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        spec: &Design,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
    ) {
        let k = spec.kind;
        let parent = table(catalog, schema, relation);
        let mut editor = None;
        match k {
            "TABLE" | "COLUMN" | "EDIT COLUMN" => {
                let mut remove = None;
                let count = self.fields.len();
                for (i, f) in self.fields.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        if k == "TABLE" {
                            section(ui, &format!("Coluna {}", i + 1));
                            if count > 1 && ui.small_button("Remover coluna").clicked() {
                                remove = Some(i)
                            }
                        }
                        f.show(ui, k, catalog.server_version_num);
                    });
                }
                if let Some(i) = remove {
                    self.fields.remove(i);
                }
                if k == "TABLE" {
                    if ui.button("+ Adicionar coluna").clicked() {
                        self.fields.push(Field::default())
                    }
                    section(ui, "Opções da tabela");
                    choice(
                        ui,
                        "Engine",
                        &mut self.mode,
                        &["InnoDB", "MyISAM", "MEMORY"],
                    );
                    input(ui, "Comentário", &mut self.comment, "");
                }
            }
            "EDIT TABLE" => {
                choice(
                    ui,
                    "Alteração",
                    &mut self.mode,
                    &["Comentário", "AUTO_INCREMENT", "InnoDB", "MyISAM", "MEMORY"],
                );
                match self.mode {
                    "Comentário" => input(ui, "Comentário", &mut self.comment, ""),
                    "AUTO_INCREMENT" => input(ui, "Próximo valor", &mut self.source, "Ex. 1000"),
                    _ => {
                        ui.weak("A troca de engine pode reconstruir e bloquear a tabela.");
                    }
                }
            }
            "INDEX" | "CONSTRAINT" | "FOREIGN KEY" => {
                if k == "INDEX" {
                    choice(
                        ui,
                        "Índice",
                        &mut self.mode,
                        &["INDEX", "UNIQUE INDEX", "FULLTEXT INDEX", "SPATIAL INDEX"],
                    )
                }
                if k == "CONSTRAINT" {
                    choice(
                        ui,
                        "Restrição",
                        &mut self.mode,
                        if catalog.server_version_num >= 80016 {
                            &["UNIQUE", "PRIMARY KEY", "CHECK"]
                        } else {
                            &["UNIQUE", "PRIMARY KEY"]
                        },
                    )
                }
                if self.mode == "CHECK" {
                    input(ui, "Expressão", &mut self.source, "Ex. quantidade > 0");
                } else {
                    columns(ui, "Colunas", parent, &mut self.selected);
                }
                if k == "FOREIGN KEY" {
                    let before = self.target.clone();
                    field(ui, "Tabela de destino", |ui| {
                        ComboBox::from_id_salt("target")
                            .width(ui.available_width())
                            .selected_text(&self.target)
                            .show_ui(ui, |ui| {
                                for obj in catalog
                                    .schemas
                                    .iter()
                                    .filter(|s| s.name == schema)
                                    .flat_map(|s| &s.objects)
                                    .filter(|o| o.kind == ObjectKind::Table)
                                {
                                    ui.selectable_value(
                                        &mut self.target,
                                        obj.name.clone(),
                                        &obj.name,
                                    );
                                }
                            });
                    });
                    if before != self.target {
                        self.references.clear()
                    }
                    columns(
                        ui,
                        "Colunas do destino",
                        table(catalog, schema, &self.target),
                        &mut self.references,
                    );
                    let actions = &["RESTRICT", "CASCADE", "SET NULL", "NO ACTION"];
                    choice(ui, "ON DELETE", &mut self.on_delete, actions);
                    choice(ui, "ON UPDATE", &mut self.on_update, actions);
                }
            }
            "TRIGGER" => {
                choice(ui, "Momento", &mut self.timing, &["BEFORE", "AFTER"]);
                choice(
                    ui,
                    "Evento",
                    &mut self.mode,
                    &["INSERT", "UPDATE", "DELETE"],
                );
                editor = Some("Corpo da trigger");
            }
            "VIEW" => editor = Some("Consulta SELECT"),
            "FUNCTION" | "PROCEDURE" => editor = Some("Parâmetros e corpo da rotina"),
            "EVENT" => editor = Some("Agendamento e ação"),
            "DATABASE" => {
                ui.weak("O novo banco usará utf8mb4.");
            }
            _ => {}
        }
        if let Some(label) = editor {
            field(ui, label, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.source)
                        .code_editor()
                        .desired_rows(10)
                        .desired_width(f32::INFINITY),
                );
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{
        Command, DatabaseProvider, DatabaseSession, Engine, Event, Profile, SessionPurpose, TlsMode,
    };
    use explorer::{Action, Target};

    #[test]
    fn mysql_designer_preserves_identifiers_and_rejects_extra_statements() {
        let catalog = Catalog {
            engine: Engine::MySql,
            schemas: vec![database::Schema {
                name: "loja".into(),
                objects: vec![],
            }],
            ..Default::default()
        };
        let d = Design::new("TABLE", Some("loja"), None);
        let mut form = MySqlForm::new(&d);
        form.fields.push(Field {
            name: "nome".into(),
            data_type: "VARCHAR(80)".into(),
            default: "'a;b'".into(),
            ..Default::default()
        });
        let sql = form.sql(&d, &catalog, "loja", "", "a`b").unwrap();
        assert!(sql.contains("CREATE TABLE `loja`.`a``b`"));
        assert!(sql.contains("PRIMARY KEY (`id`)"));
        assert!(sql.contains("DEFAULT 'a;b'"));
        form.fields[1].data_type = "VARCHAR(80)); DROP TABLE t; -- ".into();
        assert!(form.sql(&d, &catalog, "loja", "", "teste").is_err());
        let d = Design::new("PROCEDURE", Some("loja"), None);
        let mut form = MySqlForm::new(&d);
        assert!(form.sql(&d, &catalog, "loja", "", "listar").is_ok());
        form.source.push_str("; DELETE FROM teste");
        assert!(form.sql(&d, &catalog, "loja", "", "listar").is_err());
    }

    fn receive(session: &dyn DatabaseSession) -> Event {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(event) = session.try_recv() {
                return event;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Servidor MySQL sem resposta"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "MySQL local descartável com DBEAR_MYSQL_PORT e DBEAR_MYSQL_PASSWORD"]
    fn mysql_designer_and_inspector_roundtrip() {
        let schema = format!("dbear_design_{}", std::process::id());
        let connect = |db: &str| {
            let profile = Profile {
                engine: Engine::MySql,
                host: "127.0.0.1".into(),
                port: std::env::var("DBEAR_MYSQL_PORT").unwrap().parse().unwrap(),
                database: db.to_owned(),
                user: "root".into(),
                tls: TlsMode::Disable,
                ..Profile::default()
            };
            let session = dbear_mysql::Provider.open(
                profile,
                std::env::var("DBEAR_MYSQL_PASSWORD").unwrap(),
                SessionPurpose::Editor,
                Box::new(|| {}),
            );
            match receive(&*session) {
                Event::Connected(_) => {}
                e => panic!("{e:?}"),
            }
            session
        };
        let server = connect("information_schema");
        let apply = |session: &dyn DatabaseSession, sql: &str| {
            session.send(Command::ApplyDdl(sql.into())).unwrap();
            match receive(session) {
                Event::Finished(_) => {}
                e => panic!("{sql} · {e:?}"),
            }
        };
        apply(
            &*server,
            &format!("CREATE DATABASE {schema} CHARACTER SET utf8mb4"),
        );
        let db = connect(&schema);
        let catalog = || {
            db.send(Command::LoadCatalog).unwrap();
            match receive(&*db) {
                Event::Catalog(cat) => cat,
                e => panic!("{e:?}"),
            }
        };
        let query = |sql: String| {
            db.send(Command::Execute(sql.clone())).unwrap();
            match receive(&*db) {
                Event::Finished(result) => result,
                e => panic!("{sql} · {e:?}"),
            }
        };
        for (kind, name) in [
            ("TABLE", "p"),
            ("TABLE", "f`ilho"),
            ("PROCEDURE", "proc"),
            ("FUNCTION", "func"),
            ("VIEW", "vv"),
            ("EVENT", "ev"),
        ] {
            let d = Design::new(kind, Some(&schema), None);
            let mut form = MySqlForm::new(&d);
            if kind == "TABLE" {
                form.fields.push(Field {
                    name: "pid".into(),
                    data_type: "BIGINT".into(),
                    ..Default::default()
                });
                form.fields.push(Field {
                    name: "nome".into(),
                    default: "'São Paulo'".into(),
                    comment: "D'Ávila".into(),
                    ..Default::default()
                });
            }
            let sql = form.sql(&d, &catalog(), &schema, "", name).unwrap();
            apply(&*db, &sql);
        }
        for (kind, name) in [
            ("INDEX", "idx_pid"),
            ("FOREIGN KEY", "fk_p"),
            ("TRIGGER", "tr"),
            ("CONSTRAINT", "uk_p"),
            ("EDIT COLUMN", "nome"),
            ("EDIT TABLE", "f`ilho"),
        ] {
            let c = catalog();
            let t = table(&c, &schema, "f`ilho").unwrap();
            let mut d = Design::new(kind, Some(&schema), Some(t));
            if kind == "EDIT COLUMN" {
                d.column = Some(t.columns[2].clone());
            }
            let mut form = MySqlForm::new(&d);
            form.selected
                .push(if kind == "CONSTRAINT" { "nome" } else { "pid" }.into());
            form.target = "p".into();
            form.references.push("id".into());
            if kind == "EDIT COLUMN" {
                form.fields[0].data_type = "VARCHAR(200)".into();
            }
            let sql = form.sql(&d, &c, &schema, &t.name, name).unwrap();
            apply(&*db, &sql);
        }

        let c = catalog();
        let t = table(&c, &schema, "f`ilho").unwrap();
        assert_eq!(
            t.columns[2].details.default_sql.as_deref(),
            Some("São Paulo")
        );
        assert_eq!(t.columns[2].details.comment, "D'Ávila");
        let inspect = |target: Target<'_>| {
            let Some(Action::Inspect { spec, .. }) = target.open(&c) else {
                panic!("Inspeção indisponível")
            };
            for (page, sql) in &spec.sections {
                let mut result = query(sql.to_string());
                if *page == "DDL" {
                    super::super::definition::mysql_ddl(&mut result.sets[0]);
                    let ddl = super::super::definition::ddl_text(&mut result).unwrap();
                    assert!(ddl.starts_with("CREATE"), "{ddl}");
                }
            }
            if spec.diagram.is_some() {
                let result = query(crate::diagram::query_for(&spec));
                let rows = &result.sets[0].rows;
                assert_eq!(rows[0][0], spec.diagram.map(|n| n.to_string()));
                assert!(rows.iter().any(|row| row[9].as_deref() == Some("fk_p")));
            }
            if spec.data.is_some() {
                query(spec.data_sql(Some((20, 0))));
            }
        };
        inspect(Target::Schema(&schema));
        for group in [
            "Servidor",
            "Banco",
            "Bloqueios",
            "Usuários",
            "Espaços de tabelas",
        ] {
            for name in c.sections.get(group).into_iter().flatten() {
                inspect(Target::Item(explorer::Group::new(group), name));
            }
        }
        for obj in &c.schemas[0].objects {
            inspect(Target::Object(&schema, obj));
            for col in &obj.columns {
                inspect(Target::Column(&schema, obj, col));
            }
            for (label, items) in &obj.sections {
                for item in items {
                    inspect(Target::Item(
                        explorer::Group::table(label, &schema, obj),
                        item,
                    ));
                }
            }
        }
        let event = explorer::ObjectSpec::created(&c, "EVENT", &schema, "ev").unwrap();
        let Some(Action::Change(mut rename)) = event.change(&c, true) else {
            panic!()
        };
        rename.new_name = Some("ev_renamed".into());
        let sql = rename.sql().unwrap();
        assert!(sql.starts_with("ALTER DEFINER = "));
        apply(&*db, &sql);
        drop(db);
        apply(&*server, &format!("DROP DATABASE {schema}"));
    }
}
