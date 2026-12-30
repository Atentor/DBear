use super::*;

#[derive(PartialEq)]
pub(super) struct Routine {
    language: &'static str,
    returns: TypeRef,
    params: Fields,
    body: String,
}

impl Default for Routine {
    fn default() -> Self {
        Self {
            language: "plpgsql",
            returns: TypeRef::plain("text"),
            params: Fields::default(),
            body: String::new(),
        }
    }
}

impl Routine {
    pub(super) fn show(&mut self, ui: &mut Ui, kind: &str, catalog: &Catalog) {
        let function = kind == "FUNCTION";
        form_section(ui, "Assinatura da rotina");
        if function {
            self.returns.field(
                ui,
                catalog,
                "Tipo de retorno",
                &["void", "trigger", "event_trigger", "record"],
            );
        }
        let trigger = function && matches!(self.returns.ty.builtin(), "trigger" | "event_trigger");
        if trigger {
            self.language = "plpgsql";
            hint(
                ui,
                "Funções de trigger usam PL/pgSQL e não declaram parâmetros formais.",
            );
        } else {
            choice(ui, "Linguagem", &mut self.language, &["plpgsql", "sql"]);
            form_section(ui, "Parâmetros");
            self.params
                .show(ui, catalog, "Parâmetro", "Adicionar parâmetro");
        }
        form_section(ui, "Corpo da rotina");
        if self.body.is_empty()
            && self.language == "plpgsql"
            && ui.button("Inserir estrutura").clicked()
        {
            self.body = match (function, self.returns.ty.builtin()) {
                (true, "trigger") => concat!(
                    "BEGIN\n    IF TG_OP = 'DELETE' THEN\n        RETURN OLD;\n",
                    "    END IF;\n    RETURN NEW;\nEND;"
                ),
                (true, "event_trigger") => "BEGIN\n    RAISE NOTICE '% %', TG_EVENT, TG_TAG;\nEND;",
                (true, "void") | (false, _) => "BEGIN\n    RETURN;\nEND;",
                _ => "BEGIN\n    RETURN NULL;\nEND;",
            }
            .into();
        }
        ui.add(
            TextEdit::multiline(&mut self.body)
                .font(theme::script_text_font(ui))
                .desired_rows(7)
                .desired_width(f32::INFINITY)
                .hint_text(if self.language == "sql" {
                    "Comandos SQL"
                } else {
                    "BEGIN\n    …\nEND;"
                }),
        );
    }
    pub(super) fn sql(&self, kind: &str, name: &str) -> Sql {
        let function = kind == "FUNCTION";
        let trigger = function && matches!(self.returns.ty.builtin(), "trigger" | "event_trigger");
        let args = if trigger {
            String::new()
        } else {
            self.params.sql()?
        };
        let returns = if function {
            format!("\nRETURNS {}", self.returns.sql()?)
        } else {
            String::new()
        };
        let lang = if trigger { "plpgsql" } else { self.language };
        let kind = if function { "FUNCTION" } else { "PROCEDURE" };
        let body = self.body.trim();
        if body.is_empty() || body.contains('\0') {
            return Err("Informe o corpo da rotina.".into());
        }
        Ok(format!(
            "CREATE {kind} {name}({args}){returns}\nLANGUAGE {lang}\nAS {};",
            literal(body)
        ))
    }
}

#[derive(Default, PartialEq)]
struct Function {
    schema: String,
    name: String,
    signature: String,
}

impl Function {
    fn show(&mut self, ui: &mut Ui, catalog: &Catalog, event: bool) {
        let label = if event {
            "Função de evento"
        } else {
            "Função de transição"
        };
        let mut options = Vec::new();
        for schema in &catalog.schemas {
            for o in &schema.objects {
                if o.kind != ObjectKind::Function {
                    continue;
                }
                if event
                    && (o.return_type.as_deref() != Some("event_trigger")
                        || o.routine_args.as_deref() != Some(""))
                {
                    continue;
                }
                if let Some(name) = &o.routine_name {
                    options.push((&schema.name, name, &o.name));
                }
            }
        }
        field(ui, label, |ui| {
            let current = if self.signature.is_empty() {
                "Selecionar função"
            } else {
                self.signature.as_str()
            };
            combo(ui, label, current).show_ui(ui, |ui| {
                for (schema, name, sig) in &options {
                    let display = format!("{schema}.{sig}");
                    if ui
                        .selectable_label(self.signature == display, &display)
                        .clicked()
                    {
                        self.schema = schema.to_string();
                        self.name = name.to_string();
                        self.signature = display;
                    }
                }
            });
        });
        if options.is_empty() {
            hint(
                ui,
                if event {
                    "Crie uma função sem parâmetros que retorne event_trigger e atualize o catálogo."
                } else {
                    "Crie uma função que receba o estado e a entrada e devolva o novo estado."
                },
            );
        }
    }
    fn sql(&self) -> Sql {
        if self.name.is_empty() {
            return Err("Selecione uma função.".into());
        }
        qualified(&self.schema, &self.name)
    }
}

#[derive(PartialEq)]
pub(super) struct EventTrigger {
    event: &'static str,
    handler: Function,
}
impl Default for EventTrigger {
    fn default() -> Self {
        Self {
            event: "ddl_command_end",
            handler: Function::default(),
        }
    }
}
impl EventTrigger {
    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        form_section(ui, "Disparo e função");
        choice(
            ui,
            "Evento",
            &mut self.event,
            &[
                "ddl_command_end",
                "ddl_command_start",
                "sql_drop",
                "table_rewrite",
            ],
        );
        self.handler.show(ui, catalog, true);
    }
    pub(super) fn sql(&self, name: &str) -> Sql {
        Ok(format!(
            "CREATE EVENT TRIGGER {name}\n    ON {}\n    EXECUTE FUNCTION {}();",
            self.event,
            self.handler.sql()?
        ))
    }
}

#[derive(PartialEq)]
pub(super) struct Aggregate {
    preset: &'static str,
    input: TypeRef,
    state: TypeRef,
    transition: Function,
    initial: String,
}

const SUM: &str = "Soma de inteiros grandes";
const MIN: &str = "Menor inteiro grande";
const MAX: &str = "Maior inteiro grande";
const CUSTOM: &str = "Personalizada";

impl Default for Aggregate {
    fn default() -> Self {
        Self {
            preset: SUM,
            input: TypeRef::plain("bigint"),
            state: TypeRef::plain("bigint"),
            transition: Function::default(),
            initial: String::new(),
        }
    }
}
impl Aggregate {
    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        form_section(ui, "Operação de agregação");
        choice(ui, "Operação", &mut self.preset, &[SUM, MIN, MAX, CUSTOM]);
        if self.preset == CUSTOM {
            form_section(ui, "Assinatura e estado");
            self.input.field(ui, catalog, "Tipo de entrada", &[]);
            self.state.field(ui, catalog, "Tipo do estado", &[]);
            self.transition.show(ui, catalog, false);
            input(ui, "Valor inicial", &mut self.initial, "Sem valor inicial");
            hint(
                ui,
                "A função escolhida precisa receber o estado e a entrada e devolver o novo estado.",
            );
        } else {
            hint(ui, "Entrada e resultado do tipo bigint.");
        }
    }
    pub(super) fn sql(&self, name: &str) -> Sql {
        let (input, state, transition, initial) = match self.preset {
            SUM => (
                "bigint".into(),
                "bigint".into(),
                "pg_catalog.int8pl".into(),
                "0",
            ),
            MIN => (
                "bigint".into(),
                "bigint".into(),
                "pg_catalog.int8smaller".into(),
                "",
            ),
            MAX => (
                "bigint".into(),
                "bigint".into(),
                "pg_catalog.int8larger".into(),
                "",
            ),
            _ => (
                self.input.sql()?,
                self.state.sql()?,
                self.transition.sql()?,
                self.initial.as_str(),
            ),
        };
        if initial.contains('\0') {
            return Err("Valor inicial inválido.".into());
        }
        let init = if initial.is_empty() {
            String::new()
        } else {
            format!(",\n    INITCOND = {}", literal(initial))
        };
        Ok(format!(
            "CREATE AGGREGATE {name}({input}) (\n    SFUNC = {transition},\n    STYPE = {state}{init}\n);"
        ))
    }
}

#[cfg(test)]
pub(super) fn verify_on_postgres(run: &dyn Fn(&str) -> database::QueryResult) {
    let schema = "designer_general";
    let function = GeneralForm(Object::Routine(Routine {
        language: "sql",
        returns: TypeRef::plain("integer"),
        params: Fields(vec![("n".into(), TypeRef::plain("integer"))]),
        body: "SELECT n * 2".into(),
    }));
    run(&function.sql("FUNCTION", schema, "", "dobro").unwrap());
    let result = run("SELECT designer_general.dobro(21)");
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("42"));

    // The routine and the aggregate share the same schema-qualified enum
    // selected as a scalar input and as an array state/return type.
    let status = |array| TypeRef {
        ty: DataType::Custom(schema.into(), "status".into()),
        array,
    };
    let transition = GeneralForm(Object::Routine(Routine {
        language: "sql",
        returns: status(true),
        params: Fields(vec![
            ("lista".into(), status(true)),
            ("item".into(), status(false)),
        ]),
        body: "SELECT pg_catalog.array_append(lista, item)".into(),
    }));
    run(&transition.sql("FUNCTION", schema, "", "adicionar").unwrap());
    let aggregate = GeneralForm(Object::Aggregate(Aggregate {
        preset: CUSTOM,
        input: status(false),
        state: status(true),
        transition: Function {
            schema: schema.into(),
            name: "adicionar".into(),
            ..Default::default()
        },
        initial: "{}".into(),
    }));
    run(&aggregate.sql("AGGREGATE", schema, "", "juntar").unwrap());
    let result =
        run("SELECT (designer_general.juntar(estado ORDER BY id))[2] FROM designer_general.itens");
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("D'Água"));

    let procedure = GeneralForm(Object::Routine(Routine {
        params: Fields(vec![("codigo".into(), TypeRef::plain("bigint"))]),
        body: "BEGIN INSERT INTO designer_general.itens (id) VALUES (codigo); END;".into(),
        ..Default::default()
    }));
    run(&procedure.sql("PROCEDURE", schema, "", "inserir").unwrap());
    run("CALL designer_general.inserir(99)");
    let inserted = run("SELECT estado FROM designer_general.itens WHERE id = 99");
    assert_eq!(inserted.sets[0].rows[0][0].as_deref(), Some("ativo"));

    run("CREATE TABLE designer_general.eventos (tag text)");
    let handler = GeneralForm(Object::Routine(Routine {
        returns: TypeRef::plain("event_trigger"),
        body: "BEGIN INSERT INTO designer_general.eventos VALUES (TG_TAG); END;".into(),
        ..Default::default()
    }));
    run(&handler.sql("FUNCTION", schema, "", "registrar").unwrap());
    let trigger = GeneralForm(Object::EventTrigger(EventTrigger {
        handler: Function {
            schema: schema.into(),
            name: "registrar".into(),
            ..Default::default()
        },
        ..Default::default()
    }));
    run(&trigger
        .sql("EVENT TRIGGER", schema, "", "designer_general_ddl")
        .unwrap());
    run("CREATE TABLE designer_general.alvo (id int)");
    let events = run("SELECT tag FROM designer_general.eventos WHERE tag = 'CREATE TABLE'");
    assert_eq!(events.sets[0].rows.len(), 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_routine_types_are_qualified_and_arrays_preserved() {
        let custom = TypeRef {
            ty: DataType::Custom("s.ch".into(), "m\";n".into()),
            array: true,
        };
        let routine = Routine {
            language: "sql",
            returns: custom,
            params: Fields(vec![("periodo".into(), TypeRef::plain("daterange"))]),
            body: "SELECT NULL".into(),
        };
        let sql = routine.sql("FUNCTION", "periodos").unwrap();
        assert!(sql.contains("periodos(\"periodo\" daterange)\nRETURNS \"s.ch\".\"m\"\";n\"[]"));
    }
    #[test]
    fn trigger_functions_have_no_arguments_and_keep_bodies_literal() {
        let r = Routine {
            returns: TypeRef::plain("trigger"),
            params: Fields(vec![("p".into(), TypeRef::plain("text"))]),
            body: "BEGIN RAISE NOTICE 'A'; RETURN NEW; END;".into(),
            ..Default::default()
        };
        let sql = r.sql("FUNCTION", "audit").unwrap();
        assert!(sql.starts_with("CREATE FUNCTION audit()\nRETURNS trigger"));
        assert!(sql.contains("NOTICE ''A''"));
    }
    #[test]
    fn routine_and_event_require_user_input() {
        assert!(Routine::default().sql("PROCEDURE", "noop").is_err());
        assert!(EventTrigger::default().sql("notify").is_err());
    }
}
