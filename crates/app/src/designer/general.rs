//! Editors for PostgreSQL objects outside the table designer.
use super::types::DataType;
use super::window::{field, section as form_section};
use super::{ident, literal, qualified, view_query};
use database::{Catalog, ObjectKind};
use egui::{Align, ComboBox, Frame, Layout, TextEdit, Ui};
use std::collections::HashSet;
use theme::Icon;

mod routine;
mod source;

type Sql = Result<String, String>;

#[derive(PartialEq)]
pub(super) struct GeneralForm(Object);

#[derive(PartialEq)]
enum Object {
    Database(Database),
    Schema(String),
    Extension(String),
    Role(Role),
    Sequence(Sequence),
    Enum(String),
    View(source::View),
    ForeignTable(source::ForeignTable),
    Publication(source::Publication),
    Subscription {
        service: String,
        publication: String,
    },
    Routine(routine::Routine),
    Aggregate(routine::Aggregate),
    EventTrigger(routine::EventTrigger),
    Unknown,
}

impl GeneralForm {
    pub(super) fn new(kind: &str) -> Self {
        Self(match kind {
            "DATABASE" => Object::Database(Database::default()),
            "SCHEMA" => Object::Schema(String::new()),
            "EXTENSION" => Object::Extension(String::new()),
            "ROLE" => Object::Role(Role::default()),
            "SEQUENCE" => Object::Sequence(Sequence::default()),
            "TYPE" => Object::Enum(String::new()),
            "VIEW" | "MATERIALIZED VIEW" => Object::View(source::View::default()),
            "FOREIGN TABLE" => Object::ForeignTable(source::ForeignTable::default()),
            "PUBLICATION" => Object::Publication(source::Publication::default()),
            "SUBSCRIPTION" => Object::Subscription {
                service: String::new(),
                publication: String::new(),
            },
            "FUNCTION" | "PROCEDURE" => Object::Routine(routine::Routine::default()),
            "AGGREGATE" => Object::Aggregate(routine::Aggregate::default()),
            "EVENT TRIGGER" => Object::EventTrigger(routine::EventTrigger::default()),
            _ => Object::Unknown,
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        kind: &str,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
    ) {
        match &mut self.0 {
            Object::Database(db) => db.show(ui, catalog),
            Object::Schema(owner) => {
                form_section(ui, "Propriedade");
                owner_picker(ui, catalog, owner);
            }
            Object::Extension(dest) => {
                form_section(ui, "Instalação");
                picker(
                    ui,
                    "Esquema de destino",
                    dest,
                    "Padrão da extensão",
                    schemas(catalog),
                );
                hint(ui, "Algumas extensões exigem um esquema específico.");
            }
            Object::Role(role) => role.show(ui),
            Object::Sequence(seq) => seq.show(ui),
            Object::Enum(labels) => {
                form_section(ui, "Valores do tipo");
                hint(ui, "Informe um valor por linha, na ordem de classificação.");
                ui.add(
                    TextEdit::multiline(labels)
                        .desired_rows(6)
                        .desired_width(f32::INFINITY)
                        .hint_text("pendente\naprovado\ncancelado"),
                );
            }
            Object::View(view) => view.show(ui, kind, catalog, schema),
            Object::ForeignTable(table) => table.show(ui, catalog),
            Object::Publication(publi) => publi.show(ui, catalog, schema, relation),
            Object::Subscription {
                service,
                publication,
            } => {
                form_section(ui, "Origem da replicação");
                input(ui, "Serviço do servidor", service, "Nome do serviço libpq");
                input(
                    ui,
                    "Publicação de origem",
                    publication,
                    "Nome da publicação",
                );
                hint(
                    ui,
                    "A assinatura começa desativada, sem conectar ao publicador nem copiar dados.",
                );
            }
            Object::Routine(routine) => routine.show(ui, kind, catalog),
            Object::Aggregate(agg) => agg.show(ui, catalog),
            Object::EventTrigger(trigger) => trigger.show(ui, catalog),
            Object::Unknown => {}
        }
    }

    pub(super) fn sql(&self, kind: &str, schema: &str, relation: &str, name: &str) -> Sql {
        let local = || qualified(schema, name);
        let name = ident(name)?;
        match &self.0 {
            Object::Database(db) => db.sql(name),
            Object::Schema(owner) => {
                let mut sql = format!("CREATE SCHEMA {name}");
                optional_name(&mut sql, " AUTHORIZATION ", owner)?;
                Ok(format!("{sql};"))
            }
            Object::Extension(dest) => {
                let mut sql = format!("CREATE EXTENSION {name}");
                optional_name(&mut sql, " WITH SCHEMA ", dest)?;
                Ok(format!("{sql};"))
            }
            Object::Role(role) => Ok(role.sql(name)),
            Object::Sequence(seq) => seq.sql(local()?),
            Object::Enum(labels) => enum_sql(&local()?, labels),
            Object::View(view) => view.sql(kind, &local()?),
            Object::ForeignTable(table) => table.sql(&local()?),
            Object::Publication(publi) => publi.sql(&name, schema, relation),
            Object::Subscription {
                service,
                publication,
            } => {
                if service.is_empty()
                    || !service
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                {
                    return Err("Informe apenas o nome do serviço configurado no servidor.".into());
                }
                let conn = literal(&format!("service={service}"));
                Ok(format!(
                    "CREATE SUBSCRIPTION {name}\n    CONNECTION {conn}\n    PUBLICATION {}\n    WITH (connect = false);",
                    ident(publication)?
                ))
            }
            Object::Routine(routine) => routine.sql(kind, &local()?),
            Object::Aggregate(agg) => agg.sql(&local()?),
            Object::EventTrigger(trigger) => trigger.sql(&name),
            Object::Unknown => Err("Objeto desconhecido.".into()),
        }
    }
}

fn hint(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .color(ui::palette(ui).muted)
            .size(12.),
    );
}

fn input(ui: &mut Ui, label: &str, value: &mut String, placeholder: &str) {
    field(ui, label, |ui| {
        ui.add(
            TextEdit::singleline(value)
                .desired_width(f32::INFINITY)
                .min_size(egui::vec2(0., ui.spacing().interact_size.y))
                .hint_text(placeholder),
        );
    });
}

fn combo(ui: &Ui, label: &str, current: &str) -> ComboBox<'static> {
    ComboBox::from_id_salt(label)
        .width(ui.available_width())
        .selected_text(current.to_owned())
        .wrap_mode(egui::TextWrapMode::Truncate)
}

fn picker<'a>(
    ui: &mut Ui,
    label: &str,
    current: &mut String,
    empty: &str,
    options: impl IntoIterator<Item = &'a str>,
) {
    field(ui, label, |ui| {
        combo(ui, label, if current.is_empty() { empty } else { current }).show_ui(ui, |ui| {
            if ui.selectable_label(current.is_empty(), empty).clicked() {
                current.clear();
            }
            for option in options {
                if ui
                    .selectable_label(option == current.as_str(), option)
                    .clicked()
                {
                    *current = option.to_owned();
                }
            }
        });
    });
}

fn choice(ui: &mut Ui, label: &str, current: &mut &'static str, options: &[&'static str]) {
    field(ui, label, |ui| {
        combo(ui, label, current).show_ui(ui, |ui| {
            for &option in options {
                ui.selectable_value(current, option, option);
            }
        });
    });
}

fn schemas(catalog: &Catalog) -> impl Iterator<Item = &str> {
    catalog.schemas.iter().map(|s| s.name.as_str())
}

fn section<'a>(catalog: &'a Catalog, label: &str) -> impl Iterator<Item = &'a str> {
    catalog
        .sections
        .get(label)
        .into_iter()
        .flatten()
        .map(String::as_str)
}

fn owner_picker(ui: &mut Ui, catalog: &Catalog, owner: &mut String) {
    picker(
        ui,
        "Proprietário",
        owner,
        "Usuário atual",
        section(catalog, "Papéis"),
    );
}

fn optional_name(sql: &mut String, prefix: &str, name: &str) -> Result<(), String> {
    if !name.is_empty() {
        sql.push_str(prefix);
        sql.push_str(&ident(name)?);
    }
    Ok(())
}

/// Routine signatures and foreign tables share catalog types with local columns.
/// Sequence-producing serial shortcuts are only available for local columns.
#[derive(PartialEq)]
struct TypeRef {
    ty: DataType,
    array: bool,
}

impl TypeRef {
    fn plain(ty: &'static str) -> Self {
        Self {
            ty: DataType::Builtin(ty),
            array: false,
        }
    }

    fn show(&mut self, ui: &mut Ui, catalog: &Catalog, extras: &[&'static str]) {
        let width = ui.available_width();
        let changed = if extras.is_empty() {
            self.ty.picker(ui, catalog, width, false)
        } else {
            self.ty.picker_extra(ui, catalog, width, extras)
        };
        let supported = self.ty.supports_array(catalog);
        if changed && !supported {
            self.array = false;
        }
        ui.add_enabled(supported, egui::Checkbox::new(&mut self.array, "Array"));
    }

    fn field(&mut self, ui: &mut Ui, catalog: &Catalog, label: &str, extras: &[&'static str]) {
        ui.push_id(label, |ui| {
            field(ui, label, |ui| self.show(ui, catalog, extras));
        });
    }

    fn sql(&self) -> Sql {
        let mut sql = self.ty.sql()?;
        if self.array {
            sql.push_str("[]");
        }
        Ok(sql)
    }
}

/// Typed, named parameters or imported columns. SQL type tokens always come from the picker.
#[derive(Default, PartialEq)]
struct Fields(Vec<(String, TypeRef)>);

impl Fields {
    fn show(&mut self, ui: &mut Ui, catalog: &Catalog, item: &str, add: &str) {
        let mut remove = None;
        for (i, (name, ty)) in self.0.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                let palette = ui::palette(ui);
                Frame::new()
                    .fill(palette.subtle)
                    .corner_radius(5)
                    .inner_margin(10.)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(format!("{item} {}", i + 1));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui::tool(ui, Icon::Trash2, &format!("Remover {item}")) {
                                    remove = Some(i);
                                }
                            });
                        });
                        if ui.available_width() >= 320. {
                            ui.columns(2, |cols| {
                                input(&mut cols[0], "Nome", name, "");
                                ty.field(&mut cols[1], catalog, "Tipo de dados", &[]);
                            });
                        } else {
                            input(ui, "Nome", name, "");
                            ty.field(ui, catalog, "Tipo de dados", &[]);
                        }
                    });
            });
        }
        if let Some(index) = remove {
            self.0.remove(index);
        }
        if ui::action(ui, Icon::Plus, add, ui::Kind::Plain).clicked() {
            self.0.push((String::new(), TypeRef::plain("text")));
        }
    }
    fn sql(&self) -> Sql {
        let mut names = HashSet::new();
        let mut fields = Vec::new();
        for (name, ty) in &self.0 {
            if !names.insert(name) {
                return Err("Escolha nomes diferentes para os campos.".into());
            }
            fields.push(format!("{} {}", ident(name)?, ty.sql()?));
        }
        Ok(fields.join(", "))
    }
}

#[derive(Default, PartialEq)]
struct Database {
    owner: String,
    template: String,
    encoding: String,
    tablespace: String,
    limit: String,
}

impl Database {
    fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        form_section(ui, "Propriedade e armazenamento");
        owner_picker(ui, catalog, &mut self.owner);
        picker(
            ui,
            "Modelo",
            &mut self.template,
            "Padrão do servidor",
            section(catalog, "Modelos de banco"),
        );
        picker(
            ui,
            "Codificação",
            &mut self.encoding,
            "Herdar do modelo",
            ["UTF8", "LATIN1", "WIN1252", "SQL_ASCII"],
        );
        picker(
            ui,
            "Tablespace",
            &mut self.tablespace,
            "Herdar do modelo",
            section(catalog, "Espaços de tabelas").filter(|&s| s != "pg_global"),
        );
        input(ui, "Limite de conexões", &mut self.limit, "Sem limite");
        hint(
            ui,
            "Crie o banco fora de uma transação. Para mudar a codificação, selecione template0 e confira a compatibilidade com a localidade.",
        );
    }

    fn sql(&self, name: String) -> Sql {
        let mut sql = format!("CREATE DATABASE {name}");
        optional_name(&mut sql, "\n    OWNER = ", &self.owner)?;
        optional_name(&mut sql, "\n    TEMPLATE = ", &self.template)?;
        if !self.encoding.is_empty() {
            sql.push_str(&format!("\n    ENCODING = {}", literal(&self.encoding)));
        }
        optional_name(&mut sql, "\n    TABLESPACE = ", &self.tablespace)?;
        if !self.limit.trim().is_empty() {
            let n = self
                .limit
                .trim()
                .parse::<i32>()
                .ok()
                .filter(|&n| n >= -1)
                .ok_or("Informe um limite de conexões válido, use -1 para ilimitado.")?;
            sql.push_str(&format!("\n    CONNECTION LIMIT = {n}"));
        }
        Ok(format!("{sql};"))
    }
}

#[derive(Default, PartialEq)]
struct Role {
    login: bool,
    create_db: bool,
    create_role: bool,
}

impl Role {
    fn show(&mut self, ui: &mut Ui) {
        form_section(ui, "Permissões");
        ui.checkbox(&mut self.login, "Permitir login");
        ui.checkbox(&mut self.create_db, "Pode criar bancos de dados");
        ui.checkbox(&mut self.create_role, "Pode criar papéis");
        if self.login {
            hint(
                ui,
                "O papel será criado sem senha. A autenticação depende das regras do servidor.",
            );
        }
    }

    fn sql(&self, name: String) -> String {
        format!(
            "CREATE ROLE {name}{}{}{};",
            if self.login { " LOGIN" } else { " NOLOGIN" },
            if self.create_db { " CREATEDB" } else { "" },
            if self.create_role { " CREATEROLE" } else { "" }
        )
    }
}

#[derive(PartialEq)]
struct Sequence {
    ty: &'static str,
    start: String,
    step: String,
    min: String,
    max: String,
    cache: String,
    cycle: bool,
}

impl Default for Sequence {
    fn default() -> Self {
        Self {
            ty: "bigint",
            start: String::new(),
            step: "1".into(),
            min: String::new(),
            max: String::new(),
            cache: "1".into(),
            cycle: false,
        }
    }
}

impl Sequence {
    fn show(&mut self, ui: &mut Ui) {
        form_section(ui, "Geração de valores");
        choice(
            ui,
            "Tipo de dados",
            &mut self.ty,
            &["smallint", "integer", "bigint"],
        );
        input(ui, "Valor inicial", &mut self.start, "Padrão do servidor");
        input(ui, "Incremento", &mut self.step, "Diferente de zero");
        input(ui, "Mínimo", &mut self.min, "Padrão do tipo");
        input(ui, "Máximo", &mut self.max, "Padrão do tipo");
        input(ui, "Cache", &mut self.cache, "Pelo menos 1");
        ui.checkbox(&mut self.cycle, "Reiniciar ao atingir o limite");
    }

    fn sql(&self, name: String) -> Sql {
        let (lo, hi) = match self.ty {
            "smallint" => (i16::MIN as i64, i16::MAX as i64),
            "integer" => (i32::MIN as i64, i32::MAX as i64),
            _ => (i64::MIN, i64::MAX),
        };
        let step = self
            .step
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|&n| n != 0)
            .ok_or("Informe um incremento inteiro diferente de zero.")?;
        let cache = self
            .cache
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or("O cache deve ser um inteiro positivo.")?;
        let bound = |s: &str, default: i64| {
            if s.trim().is_empty() {
                return Ok(default);
            }
            s.trim()
                .parse::<i64>()
                .ok()
                .filter(|n| (lo..=hi).contains(n))
                .ok_or("Valor fora do intervalo do tipo escolhido.")
        };
        let min = bound(&self.min, if step > 0 { 1 } else { lo })?;
        let max = bound(&self.max, if step > 0 { hi } else { -1 })?;
        let start = bound(&self.start, if step > 0 { min } else { max })?;
        if min >= max || !(min..=max).contains(&start) {
            return Err(
                "O mínimo deve ser menor que o máximo e o início precisa estar nesse intervalo."
                    .into(),
            );
        }
        let cycle = if self.cycle { "CYCLE" } else { "NO CYCLE" };
        Ok(format!(
            "CREATE SEQUENCE {name} AS {}\n    INCREMENT BY {step} MINVALUE {min} MAXVALUE {max}\n    START WITH {start} CACHE {cache} {cycle};",
            self.ty
        ))
    }
}

fn enum_sql(name: &str, labels: &str) -> Sql {
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for value in labels.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if value.len() > 63 || value.contains('\0') || !seen.insert(value) {
            return Err("Use valores diferentes, com até 63 bytes cada.".into());
        }
        values.push(literal(value));
    }
    if values.is_empty() {
        return Err("Adicione pelo menos um valor.".into());
    }
    Ok(format!(
        "CREATE TYPE {name} AS ENUM ({});",
        values.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requer PostgreSQL local descartável com usuário administrador"]
    fn create_general_objects_on_postgres() {
        crate::designer::test_db::run(|run| {
            let create = |form: GeneralForm, kind: &str, name: &str| {
                run(&form.sql(kind, "designer_general", "", name).unwrap());
            };
            create(GeneralForm::new("SCHEMA"), "SCHEMA", "designer_general");
            create(GeneralForm::new("ROLE"), "ROLE", "designer_general_leitor");
            create(
                GeneralForm(Object::Enum("ativo\nD'Água".into())),
                "TYPE",
                "status",
            );
            create(
                GeneralForm(Object::Sequence(Sequence {
                    start: "4".into(),
                    step: "2".into(),
                    ..Default::default()
                })),
                "SEQUENCE",
                "numero",
            );
            run("CREATE TABLE designer_general.itens (
                id bigint PRIMARY KEY DEFAULT nextval('designer_general.numero'),
                estado designer_general.status DEFAULT 'ativo'
            )");
            run("INSERT INTO designer_general.itens DEFAULT VALUES");
            run("INSERT INTO designer_general.itens (estado) VALUES ('D''Água')");
            create(GeneralForm::new("AGGREGATE"), "AGGREGATE", "soma");
            let total = run("SELECT designer_general.soma(id) FROM designer_general.itens");
            assert_eq!(total.sets[0].rows[0][0].as_deref(), Some("10"));
            let role =
                run("SELECT rolcanlogin FROM pg_roles WHERE rolname = 'designer_general_leitor'");
            assert_eq!(role.sets[0].rows[0][0].as_deref(), Some("f"));

            source::verify_on_postgres(run);
            routine::verify_on_postgres(run);
            let subscription = GeneralForm(Object::Subscription {
                service: "designer_local".into(),
                publication: "origem".into(),
            });
            let sql = subscription
                .sql("SUBSCRIPTION", "", "", "designer_offline")
                .unwrap();
            assert!(sql.ends_with("WITH (connect = false);"));
            run(&sql);
            let result =
                run("SELECT subenabled FROM pg_subscription WHERE subname='designer_offline'");
            assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("f"));
        });
    }

    #[test]
    fn database_identifiers_keep_spaces_quotes_and_limits() {
        let db = Database {
            owner: "O\"Brien".into(),
            template: "template0".into(),
            limit: "25".into(),
            ..Default::default()
        };
        let sql = db.sql(ident("Loja Sul").unwrap()).unwrap();
        assert!(sql.contains("OWNER = \"O\"\"Brien\""));
        assert!(sql.contains("TEMPLATE = \"template0\""));
        assert!(sql.ends_with("CONNECTION LIMIT = 25;"));
    }

    #[test]
    fn descending_sequence_respects_boundaries() {
        let mut seq = Sequence {
            step: "-1".into(),
            ty: "smallint",
            ..Default::default()
        };
        assert!(seq.sql("s".into()).unwrap().contains("START WITH -1"));
        seq.max = "32768".into();
        assert!(seq.sql("s".into()).is_err());
        seq.max.clear();
        seq.step = "0".into();
        assert!(seq.sql("s".into()).is_err());
    }

    #[test]
    fn enum_validates_labels_and_keeps_order() {
        assert!(enum_sql("status", "A\nA").is_err());
        let sql = enum_sql("status", "Z\nD'Água").unwrap();
        assert!(sql.find("'Z'").unwrap() < sql.find("D''Água").unwrap());
    }

    #[test]
    fn subscription_accepts_only_a_named_service_and_starts_offline() {
        let subscription = |service: &str| {
            GeneralForm(Object::Subscription {
                service: service.into(),
                publication: "Estoque".into(),
            })
            .sql("SUBSCRIPTION", "", "", "replica")
        };
        assert!(subscription("host=localhost").is_err());
        let sql = subscription("loja-central").unwrap();
        assert!(sql.contains("service=loja-central"));
        assert!(sql.ends_with("WITH (connect = false);"));
    }

    #[test]
    fn forms_fit_the_sidebar_with_an_empty_catalog() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let catalog = Catalog::default();
        for kind in [
            "DATABASE",
            "SCHEMA",
            "EXTENSION",
            "ROLE",
            "SEQUENCE",
            "TYPE",
            "VIEW",
            "MATERIALIZED VIEW",
            "FOREIGN TABLE",
            "PUBLICATION",
            "SUBSCRIPTION",
            "FUNCTION",
            "PROCEDURE",
            "AGGREGATE",
            "EVENT TRIGGER",
        ] {
            let mut form = GeneralForm::new(kind);
            for width in [320., 490.] {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 850.),
                    )),
                    ..Default::default()
                };
                let frame = ctx.run_ui(input, |ui| {
                    let right_edge = ui.max_rect().right();
                    let content = ui.scope(|ui| form.show(ui, kind, &catalog, "public", ""));
                    assert!(
                        content.response.rect.right() <= right_edge + 1.,
                        "{kind} exceeds the sidebar width of {width}"
                    );
                });
                frame.drop_without_applying_deltas();
            }
            assert!(form.sql(kind, "public", "", "").is_err());
        }
    }
}
