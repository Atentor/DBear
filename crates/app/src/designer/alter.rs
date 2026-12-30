//! Property changes for existing objects. Keep the catalog identity separate
//! from the editable controls, including the signature of overloaded routines.
use super::window::{field, section};
use super::{ident, literal, qualified};
use database::{Catalog, ObjectKind, ResultSet};
use egui::{ComboBox, TextEdit, Ui};
use explorer::{ObjectSpec, Target};

pub(crate) struct AlterForm {
    kind: &'static str,
    target: String,
    owner: Option<Value>,
    comment: Value,
    clear_comment: bool,
    fields: Vec<Field>,
}

#[derive(Default)]
struct Value {
    original: String,
    draft: String,
}

impl Value {
    fn fill(&mut self, value: &str) {
        self.original = value.to_owned();
        self.draft = value.to_owned();
    }
    fn changed(&self) -> bool {
        self.draft != self.original
    }
}

struct Field {
    label: &'static str,
    input: Input,
    value: Value,
}

enum Input {
    Integer(&'static str),
    Choice(&'static [(&'static str, &'static str)]),
}

impl Field {
    fn new(label: &'static str, input: Input) -> Self {
        Self {
            label,
            input,
            value: Value::default(),
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        let v = &mut self.value;
        field(ui, self.label, |ui| match self.input {
            Input::Integer(_) => {
                ui.add(
                    TextEdit::singleline(&mut v.draft)
                        .hint_text("Manter")
                        .min_size(egui::vec2(0., ui.spacing().interact_size.y))
                        .desired_width(f32::INFINITY),
                );
            }
            Input::Choice(choices) => {
                picker(ui, self.label, v, choices.iter().map(|&(name, _)| name));
            }
        });
    }

    fn clause(&self) -> Result<String, String> {
        let raw = self.value.draft.as_str();
        match self.input {
            Input::Choice(choices) => choices
                .iter()
                .find(|&&(value, _)| raw == value)
                .map(|&(_, sql)| sql.to_owned())
                .ok_or_else(|| format!("Selecione um valor para {}.", self.label)),
            Input::Integer(option) => {
                let n = raw
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| format!("Informe um inteiro para {}.", self.label))?;
                match option {
                    "CACHE" if n < 1 => return Err("O cache deve ser positivo.".into()),
                    "INCREMENT BY" if n == 0 => {
                        return Err("O incremento deve ser diferente de zero.".into());
                    }
                    "CONNECTION LIMIT" if !(-1..=i64::from(i32::MAX)).contains(&n) => {
                        return Err(
                            "Use -1 para conexões ilimitadas ou um limite entre 0 e 2147483647."
                                .into(),
                        );
                    }
                    _ => {}
                }
                Ok(format!("{option} {n}"))
            }
        }
    }
}

fn picker<'a>(ui: &mut Ui, label: &str, value: &mut Value, items: impl Iterator<Item = &'a str>) {
    ComboBox::from_id_salt(label)
        .width(ui.available_width())
        .truncate()
        .selected_text(if value.draft.is_empty() {
            "Manter"
        } else {
            &value.draft
        })
        .show_ui(ui, |ui| {
            if value.original.is_empty() {
                ui.selectable_value(&mut value.draft, String::new(), "Manter");
            }
            for item in items {
                if ui.selectable_label(value.draft == item, item).clicked() {
                    value.draft = item.to_owned();
                }
            }
        });
}

impl AlterForm {
    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.clear_comment
            || self.comment.changed()
            || self.owner.as_ref().is_some_and(Value::changed)
            || self.fields.iter().any(|field| field.value.changed())
    }

    pub(crate) fn new(object: &ObjectSpec, catalog: &Catalog) -> Option<Self> {
        let (kind, target) = match object.target(catalog)? {
            Target::Database(name) => ("DATABASE", ident(name).ok()?),
            Target::Schema(name) => ("SCHEMA", ident(name).ok()?),
            Target::Object(schema, obj) => {
                use ObjectKind::*;
                let kind = match obj.kind {
                    Sequence => "SEQUENCE",
                    View => "VIEW",
                    MaterializedView => "MATERIALIZED VIEW",
                    ForeignTable => "FOREIGN TABLE",
                    DataType if obj.is_domain => "DOMAIN",
                    DataType => "TYPE",
                    Function => "FUNCTION",
                    Procedure => "PROCEDURE",
                    Aggregate => "AGGREGATE",
                    _ => return None,
                };
                let target = if matches!(obj.kind, Function | Procedure | Aggregate) {
                    let name = qualified(schema, obj.routine_name.as_deref()?).ok()?;
                    format!("{name}({})", obj.routine_args.as_ref()?)
                } else {
                    qualified(schema, &obj.name).ok()?
                };
                (kind, target)
            }
            Target::Item(group, name) => {
                let kind = match group.label {
                    "Papéis" if !name.starts_with("pg_") => "ROLE",
                    "Publicações" => "PUBLICATION",
                    "Assinaturas" => "SUBSCRIPTION",
                    "Triggers de evento" => "EVENT TRIGGER",
                    "Servidores estrangeiros" => "SERVER",
                    "Espaços de tabelas" if !name.starts_with("pg_") => "TABLESPACE",
                    "Extensões" => "EXTENSION",
                    _ => return None,
                };
                let name = if kind == "EXTENSION" {
                    // The catalog labels extensions with the installed version.
                    let (name, version) = name.split_once(" · ")?;
                    if version.contains(" · ") {
                        return None;
                    }
                    name
                } else {
                    name
                };
                (kind, ident(name).ok()?)
            }
            _ => return None,
        };
        Some(Self::for_target(kind, target))
    }

    fn for_target(kind: &'static str, target: String) -> Self {
        use Input::*;
        let field = Field::new;
        let limit = || field("Limite de conexões", Integer("CONNECTION LIMIT"));
        let fields = match kind {
            "ROLE" => vec![
                limit(),
                field("Login", Choice(&[("Sim", "LOGIN"), ("Não", "NOLOGIN")])),
            ],
            "DATABASE" => vec![limit()],
            "SEQUENCE" => vec![
                field("Início", Integer("START WITH")),
                field("Incremento", Integer("INCREMENT BY")),
                field("Mínimo", Integer("MINVALUE")),
                field("Máximo", Integer("MAXVALUE")),
                field("Cache", Integer("CACHE")),
                field("Cíclica", Choice(&[("Sim", "CYCLE"), ("Não", "NO CYCLE")])),
            ],
            "FUNCTION" => vec![
                field(
                    "Volatilidade",
                    Choice(&[
                        ("Volátil", "VOLATILE"),
                        ("Estável", "STABLE"),
                        ("Imutável", "IMMUTABLE"),
                    ]),
                ),
                field(
                    "Entrada nula",
                    Choice(&[
                        ("Executar função", "CALLED ON NULL INPUT"),
                        ("Retornar NULL", "RETURNS NULL ON NULL INPUT"),
                    ]),
                ),
            ],
            "VIEW" => vec![field(
                "Verificação de escrita",
                Choice(&[
                    ("Local", "SET (check_option = local)"),
                    ("Em cascata", "SET (check_option = cascaded)"),
                    ("Desativada", "RESET (check_option)"),
                ]),
            )],
            "EVENT TRIGGER" => vec![field(
                "Estado",
                Choice(&[
                    ("Ativado", "ENABLE"),
                    ("Desativado", "DISABLE"),
                    ("Sempre", "ENABLE ALWAYS"),
                    ("Réplica", "ENABLE REPLICA"),
                ]),
            )],
            _ => vec![],
        };
        Self {
            kind,
            target,
            owner: (!matches!(kind, "ROLE" | "EXTENSION")).then(Value::default),
            comment: Value::default(),
            clear_comment: false,
            fields,
        }
    }

    // Relation summaries are single records. The General page transposes a
    // record into a property/value grid. Missing fields always mean "keep".
    pub(crate) fn prefill(&mut self, set: &ResultSet) {
        let read = |label: &str| {
            if set.columns == ["Propriedade", "Valor"] {
                set.rows
                    .iter()
                    .find(|row| row.first().and_then(Option::as_deref) == Some(label))?
                    .get(1)?
                    .as_deref()
            } else {
                let i = set.columns.iter().position(|name| name == label)?;
                set.rows.first()?.get(i)?.as_deref()
            }
        };
        if let Some(owner) = &mut self.owner
            && let Some(value) = read("Proprietário").or_else(|| read("proprietario"))
        {
            owner.fill(value);
        }
        if let Some(comment) = read("Comentário") {
            self.comment.fill(comment);
        }
        for field in &mut self.fields {
            if let Some(value) = read(field.label) {
                field.value.fill(value);
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let colors = ui::palette(ui);
        field(ui, "Objeto", |ui| {
            ui.add(
                egui::Label::new(egui::RichText::new(&self.target).font(theme::script_font()))
                    .wrap()
                    .selectable(true),
            );
        });
        if let Some(owner) = &mut self.owner {
            section(ui, "Propriedade");
            field(ui, "Proprietário", |ui| {
                picker(
                    ui,
                    "owner",
                    owner,
                    catalog
                        .sections
                        .get("Papéis")
                        .into_iter()
                        .flatten()
                        .map(String::as_str),
                );
            });
            if owner.changed() {
                ui.colored_label(
                    colors.warning,
                    "A transferência de propriedade pode alterar seus privilégios.",
                );
            }
        }
        if !self.fields.is_empty() {
            section(ui, "Configurações");
        }
        for row in self.fields.chunks_mut(2) {
            if row.len() == 2 && ui.available_width() >= 380. {
                ui.columns(2, |cols| {
                    for (field, col) in row.iter_mut().zip(cols) {
                        field.show(col);
                    }
                });
            } else {
                for field in row {
                    field.show(ui);
                }
            }
        }
        match self.kind {
            "SEQUENCE" => {
                ui.colored_label(
                    colors.muted,
                    "Início define o valor para um futuro reinício. A posição atual é preservada.",
                );
            }
            "DATABASE" | "ROLE" => {
                ui.colored_label(colors.muted, "Use -1 para conexões ilimitadas.");
            }
            "VIEW" => {
                ui.colored_label(
                    colors.muted,
                    "A verificação aplica o filtro da view às inserções e atualizações.",
                );
            }
            _ => {}
        }
        section(ui, "Comentário");
        ui.add_enabled(
            !self.clear_comment,
            TextEdit::multiline(&mut self.comment.draft)
                .desired_width(f32::INFINITY)
                .desired_rows(3)
                .hint_text(if self.comment.original.is_empty() {
                    "Manter comentário atual"
                } else {
                    "O comentário será removido"
                }),
        );
        ui.checkbox(&mut self.clear_comment, "Remover comentário");
    }

    pub(super) fn sql(&self) -> Result<String, String> {
        let mut statements = Vec::new();
        let target = format!("{} {}", self.kind, self.target);
        let options = self
            .fields
            .iter()
            .filter(|f| f.value.changed() && !f.value.draft.is_empty())
            .map(Field::clause)
            .collect::<Result<Vec<_>, _>>()?;
        if !options.is_empty() {
            statements.push(format!("ALTER {target} {};", options.join(" ")));
        }
        if self.clear_comment || self.comment.changed() {
            let text = &self.comment.draft;
            let value = if self.clear_comment || text.is_empty() {
                "NULL".to_owned()
            } else if text.contains('\0') {
                return Err("Remova os caracteres nulos do comentário.".into());
            } else {
                literal(text)
            };
            statements.push(format!("COMMENT ON {target} IS {value};"));
        }
        // Keep ownership until every other requested operation has completed.
        if let Some(owner) = &self.owner
            && owner.changed()
        {
            statements.push(format!("ALTER {target} OWNER TO {};", ident(&owner.draft)?));
        }
        if statements.is_empty() {
            return Err("Altere uma propriedade do objeto.".into());
        }
        Ok(statements.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_properties_are_preserved_unless_changed() {
        let mut catalog = Catalog::default();
        catalog.schemas.push(database::Schema {
            name: "vendas\" antigo".into(),
            objects: vec![],
        });
        let object = ObjectSpec::created(&catalog, "SCHEMA", "", "vendas\" antigo").unwrap();
        let mut form = AlterForm::new(&object, &catalog).unwrap();
        form.prefill(&ResultSet {
            columns: vec!["Propriedade".into(), "Valor".into()],
            rows: vec![
                vec![Some("Proprietário".into()), Some("antigo".into())],
                vec![Some("Comentário".into()), Some("Itens".into())],
            ],
            ..Default::default()
        });
        assert!(form.sql().is_err());
        assert_eq!(form.comment.draft, "Itens");
        form.comment.draft = "Caixa d'água".into();
        form.owner.as_mut().unwrap().draft = "novo\"dono".into();
        assert_eq!(
            form.sql().unwrap(),
            r#"COMMENT ON SCHEMA "vendas"" antigo" IS E'Caixa d''água';
ALTER SCHEMA "vendas"" antigo" OWNER TO "novo""dono";"#
        );
        form.clear_comment = true;
        assert!(form.sql().unwrap().contains(" IS NULL;"));
    }

    #[test]
    fn invalid_numbers_and_choices_never_become_sql() {
        let mut form = AlterForm::for_target("ROLE", "\"operador\"".into());
        assert!(form.owner.is_none());
        for invalid in ["-2", "1; SELECT 1", "9999999999"] {
            form.fields[0].value.draft = invalid.into();
            assert!(form.sql().is_err());
        }
        form.fields[0].value.draft = "-1".into();
        form.fields[1].value.draft = "SUPERUSER".into();
        assert!(form.sql().is_err());
        form.fields[1].value.draft = "Não".into();
        assert_eq!(
            form.sql().unwrap(),
            r#"ALTER ROLE "operador" CONNECTION LIMIT -1 NOLOGIN;"#
        );
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn change_properties_on_postgres() {
        crate::designer::test_db::run(|run| {
            run("CREATE SCHEMA designer_alter;
                 CREATE SEQUENCE designer_alter.seq START 10 INCREMENT 3;
                 CREATE FUNCTION designer_alter.f(int) RETURNS int LANGUAGE sql AS 'SELECT $1';
                 CREATE FUNCTION designer_alter.f(text) RETURNS text LANGUAGE sql AS 'SELECT $1';
                 CREATE TABLE designer_alter.itens (id int);
                 CREATE VIEW designer_alter.v AS SELECT * FROM designer_alter.itens WHERE id > 0;");
            let mut seq = AlterForm::for_target("SEQUENCE", "designer_alter.seq".into());
            seq.fields[1].value.draft = "5".into();
            seq.fields[5].value.draft = "Sim".into();
            run(&seq.sql().unwrap());
            let set = run(
                "SELECT start_value, increment_by, cycle FROM pg_sequences WHERE schemaname = 'designer_alter' AND sequencename = 'seq'",
            );
            assert_eq!(
                set.sets[0].rows[0],
                [Some("10".into()), Some("5".into()), Some("t".into())]
            );
            let mut f =
                AlterForm::for_target("FUNCTION", "designer_alter.f(pg_catalog.int4)".into());
            f.fields[0].value.draft = "Estável".into();
            f.fields[1].value.draft = "Retornar NULL".into();
            run(&f.sql().unwrap());
            let set = run(
                "SELECT provolatile, proisstrict FROM pg_proc WHERE oid = 'designer_alter.f(int)'::regprocedure",
            );
            assert_eq!(set.sets[0].rows[0], [Some("s".into()), Some("t".into())]);
            let set = run(
                "SELECT provolatile, proisstrict FROM pg_proc WHERE oid = 'designer_alter.f(text)'::regprocedure",
            );
            assert_eq!(set.sets[0].rows[0], [Some("v".into()), Some("f".into())]);
            let mut v = AlterForm::for_target("VIEW", "designer_alter.v".into());
            v.prefill(&ResultSet {
                columns: vec!["Comentário".into()],
                rows: vec![vec![Some("Atual".into())]],
                ..Default::default()
            });
            v.fields[0].value.draft = "Local".into();
            assert_eq!(
                v.sql().unwrap(),
                "ALTER VIEW designer_alter.v SET (check_option = local);"
            );
            run(&v.sql().unwrap());
        });
    }
}
