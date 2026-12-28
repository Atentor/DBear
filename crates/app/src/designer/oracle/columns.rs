use super::*;
use controls::choice;

#[cfg(test)]
#[test]
fn legacy_types_reject_identity_boolean_and_extended_lengths() {
    let catalog = Catalog {
        engine: database::Engine::Oracle,
        oracle_legacy: true,
        server_version_num: 110200,
        ..Default::default()
    };
    let field = Field {
        ty: "NUMBER".into(),
        identity: "BY DEFAULT",
        ..Default::default()
    };
    assert!(field.definition(&catalog).is_err());
    for (ty, max) in [("VARCHAR2", 4000), ("RAW", 2000)] {
        let mut field = Field {
            ty: ty.into(),
            length: max,
            ..Default::default()
        };
        assert!(field.definition(&catalog).is_ok());
        field.length += 1;
        assert!(field.definition(&catalog).is_err());
    }
    let field = Field {
        ty: "BOOLEAN".into(),
        ..Default::default()
    };
    assert!(field.definition(&catalog).is_err());
}

pub(super) struct Field {
    pub name: String,
    pub pk: bool,
    ty: String,
    owner: String,
    length: u32,
    unit: &'static str,
    precision: u8,
    scale: i8,
    nullable: bool,
    identity: &'static str,
    default_sql: String,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            name: String::new(),
            pk: false,
            ty: "VARCHAR2".into(),
            owner: String::new(),
            length: 100,
            unit: "CHAR",
            precision: 0,
            scale: 0,
            nullable: true,
            identity: "",
            default_sql: String::new(),
        }
    }
}

impl Field {
    fn max_length(&self, catalog: &Catalog) -> u32 {
        match self.ty.as_str() {
            "CHAR" | "NCHAR" => 2_000,
            "RAW" if catalog.oracle_legacy => 2_000,
            _ if catalog.oracle_legacy => 4_000,
            _ => 32_767,
        }
    }
    // Keep byte/character semantics when resizing a column from the catalog.
    pub(super) fn from_column(column: &Column) -> Self {
        let mut field = Self {
            name: column.name.clone(),
            pk: column.primary_key,
            ty: column.details.type_name.clone(),
            owner: column.details.type_schema.clone(),
            nullable: column.nullable,
            ..Default::default()
        };
        if !field.owner.is_empty() {
            return field;
        }
        let Some((kind, args)) = column.data_type.split_once('(') else {
            field.ty.clone_from(&column.data_type);
            return field;
        };
        let Some((params, suffix)) = args.split_once(')') else {
            return field;
        };
        match kind {
            "NUMBER" | "FLOAT" => {
                let (precision, scale) = params.split_once(',').unwrap_or((params, "0"));
                field.precision = precision.parse().unwrap_or_default();
                field.scale = scale.parse().unwrap_or_default();
            }
            "TIMESTAMP" => {
                field.ty = format!("{kind}{suffix}");
                field.precision = params.parse().unwrap_or(6);
            }
            "VARCHAR2" | "CHAR" | "NVARCHAR2" | "NCHAR" | "RAW" => {
                let (length, unit) = params.split_once(' ').unwrap_or((params, "CHAR"));
                field.length = length.parse().unwrap_or(1);
                field.unit = if unit == "BYTE" { "BYTE" } else { "CHAR" };
            }
            _ => {}
        }
        field
    }

    fn datatype(&self, catalog: &Catalog) -> Sql {
        let ty = self.ty.as_str();
        if !self.owner.is_empty() {
            if !catalog
                .field_types
                .iter()
                .any(|t| t.name == ty && t.schema == self.owner)
            {
                return Err("O tipo selecionado não está mais disponível.".into());
            }
            return qualified(&self.owner, ty);
        }
        if matches!(ty, "VARCHAR2" | "NVARCHAR2" | "CHAR" | "NCHAR" | "RAW")
            && self.length > self.max_length(catalog)
        {
            return Err(format!(
                "Tamanho de {ty} acima do limite para esta conexão."
            ));
        }
        Ok(match ty {
            "NUMBER" if self.precision > 0 && self.scale == 0 => {
                format!("NUMBER({})", self.precision)
            }
            "NUMBER" if self.precision > 0 => format!("NUMBER({},{})", self.precision, self.scale),
            "NUMBER" if self.scale != 0 => format!("NUMBER(*,{})", self.scale),
            "FLOAT" if self.precision > 0 => format!("FLOAT({})", self.precision),
            "TIMESTAMP" | "TIMESTAMP WITH TIME ZONE" | "TIMESTAMP WITH LOCAL TIME ZONE"
                if self.precision > 0 =>
            {
                format!("TIMESTAMP({}){}", self.precision, &ty["TIMESTAMP".len()..])
            }
            "VARCHAR2" | "CHAR" => format!("{ty}({} {})", self.length, self.unit),
            "NVARCHAR2" | "NCHAR" | "RAW" => format!("{ty}({})", self.length),
            "NUMBER"
            | "DATE"
            | "TIMESTAMP"
            | "CLOB"
            | "BLOB"
            | "NCLOB"
            | "FLOAT"
            | "BINARY_FLOAT"
            | "BINARY_DOUBLE"
            | "TIMESTAMP WITH TIME ZONE"
            | "TIMESTAMP WITH LOCAL TIME ZONE"
            | "INTERVAL YEAR TO MONTH"
            | "INTERVAL DAY TO SECOND" => ty.to_owned(),
            "BOOLEAN" if !catalog.oracle_legacy && catalog.server_version_num >= 230000 => {
                ty.to_owned()
            }
            _ => return Err("Escolha um tipo Oracle válido.".into()),
        })
    }

    pub(super) fn definition(&self, catalog: &Catalog) -> Sql {
        let mut sql = self.datatype(catalog)?;
        if !self.identity.is_empty() {
            if catalog.oracle_legacy {
                return Err("Use uma sequência e uma trigger no Oracle 10g/11g.".into());
            }
            if self.ty != "NUMBER" || !self.owner.is_empty() || !self.default_sql.trim().is_empty()
            {
                return Err("Use NUMBER sem valor padrão para uma identidade.".into());
            }
            sql.push_str(&format!(" GENERATED {} AS IDENTITY", self.identity));
        } else if !self.default_sql.trim().is_empty() {
            sql.push_str(&format!(
                " DEFAULT {}",
                default_expression(&self.default_sql, catalog)?
            ));
        }
        if !self.nullable && !self.pk && self.identity.is_empty() {
            sql.push_str(" NOT NULL");
        }
        Ok(sql)
    }

    fn type_picker(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let current = if self.owner.is_empty() {
            self.ty.clone()
        } else {
            format!("{}.{}", self.owner, self.ty)
        };
        ComboBox::from_id_salt("datatype")
            .selected_text(current)
            .width(154.)
            .truncate()
            .show_ui(ui, |ui| {
                for field in &catalog.field_types {
                    if catalog.oracle_legacy && field.schema.is_empty() && field.name == "BOOLEAN" {
                        continue;
                    }
                    let label = if field.schema.is_empty() {
                        field.name.clone()
                    } else {
                        format!("{}.{}", field.schema, field.name)
                    };
                    if ui
                        .selectable_label(
                            self.ty == field.name && self.owner == field.schema,
                            label,
                        )
                        .clicked()
                    {
                        if self.ty != field.name || self.owner != field.schema {
                            self.precision = 0;
                            self.scale = 0;
                        }
                        self.ty.clone_from(&field.name);
                        self.owner.clone_from(&field.schema);
                        if !self.owner.is_empty() || self.ty != "NUMBER" {
                            self.identity = "";
                        }
                    }
                }
            });
        if !self.owner.is_empty() {
            return;
        }
        match self.ty.as_str() {
            "CHAR" | "VARCHAR2" | "NCHAR" | "NVARCHAR2" | "RAW" => {
                ui.label("Tamanho");
                let max_length = self.max_length(catalog);
                ui.add(egui::DragValue::new(&mut self.length).range(1..=max_length));
                if matches!(self.ty.as_str(), "CHAR" | "VARCHAR2") {
                    choice(ui, "unit", &mut self.unit, &["CHAR", "BYTE"]);
                }
            }
            "NUMBER" => {
                ui.label("Precisão");
                ui.add(egui::DragValue::new(&mut self.precision).range(0..=38))
                    .on_hover_text("Zero mantém a precisão padrão.");
                if self.precision > 0 || self.scale != 0 {
                    ui.label("Escala");
                    ui.add(egui::DragValue::new(&mut self.scale).range(-84..=127));
                }
            }
            "FLOAT"
            | "TIMESTAMP"
            | "TIMESTAMP WITH TIME ZONE"
            | "TIMESTAMP WITH LOCAL TIME ZONE" => {
                let max = if self.ty == "FLOAT" { 126 } else { 9 };
                ui.label("Precisão");
                ui.add(egui::DragValue::new(&mut self.precision).range(0..=max))
                    .on_hover_text("Zero mantém a precisão padrão.");
            }
            _ => {}
        }
    }

    fn show(&mut self, ui: &mut Ui, catalog: &Catalog, new_table: bool) {
        ui.horizontal_wrapped(|ui| {
            if new_table {
                ui.add(
                    TextEdit::singleline(&mut self.name)
                        .hint_text("Nome da coluna")
                        .desired_width(160.),
                );
            }
            self.type_picker(ui, catalog);
            ui.checkbox(&mut self.pk, "PK");
            ui.add_enabled_ui(!self.pk && self.identity.is_empty(), |ui| {
                ui.checkbox(&mut self.nullable, "Aceita NULL");
            });
        });
        ui.horizontal_wrapped(|ui| {
            if !catalog.oracle_legacy && self.ty == "NUMBER" && self.owner.is_empty() {
                ui.label("Identidade");
                choice(
                    ui,
                    "identity",
                    &mut self.identity,
                    &["", "ALWAYS", "BY DEFAULT", "BY DEFAULT ON NULL"],
                );
            }
            if self.identity.is_empty() {
                ui.label("Padrão");
                ui.add(
                    TextEdit::singleline(&mut self.default_sql)
                        .desired_width(212.)
                        .hint_text("Expressão SQL opcional"),
                );
            } else {
                self.default_sql.clear();
            }
        });
    }
}

impl OracleForm {
    pub(super) fn table_sql(&self, name: &str, catalog: &Catalog) -> Sql {
        let mut seen = HashSet::new();
        let mut definitions = Vec::new();
        let mut pk = Vec::new();
        let mut identity = false;
        for col in &self.fields {
            let id = ident(&col.name)?;
            if !seen.insert(&col.name) {
                return Err(format!("Coluna repetida · {}", col.name));
            }
            if !col.identity.is_empty() && std::mem::replace(&mut identity, true) {
                return Err("A tabela já tem uma coluna de identidade.".into());
            }
            if col.pk {
                pk.push(id.clone());
            }
            definitions.push(format!("{id} {}", col.definition(catalog)?));
        }
        if definitions.is_empty() {
            return Err("Inclua uma coluna na tabela.".into());
        }
        if !pk.is_empty() {
            definitions.push(format!("PRIMARY KEY ({})", pk.join(", ")));
        }
        Ok(format!(
            "CREATE TABLE {name} (\n    {}\n)",
            definitions.join(",\n    ")
        ))
    }

    pub(super) fn edit_column(
        &self,
        column: &Column,
        catalog: &Catalog,
        table: &str,
        id: &str,
    ) -> Sql {
        let alter = format!("ALTER TABLE {table} MODIFY");
        let regular = column.details.identity.is_empty() && column.details.generated.is_empty();
        match self.mode {
            "Comentário" if column.details.comment != self.note => Ok(format!(
                "COMMENT ON COLUMN {table}.{id} IS {}",
                comment(&self.note)
            )),
            "Comentário" => Err("Altere o comentário da coluna.".into()),
            "Tipo" if regular => {
                let new_type = self.fields[0].datatype(catalog)?;
                if new_type == column.data_type {
                    return Err("Altere o tipo ou o tamanho da coluna.".into());
                }
                Ok(format!("{alter} ({id} {new_type})"))
            }
            "Padrão" if regular => {
                let default = if self.source.trim().is_empty() {
                    "NULL".into()
                } else {
                    default_expression(&self.source, catalog)?
                };
                Ok(format!("{alter} ({id} DEFAULT {default})"))
            }
            "Permitir NULL" if regular && !column.primary_key && !column.nullable => {
                Ok(format!("{alter} ({id} NULL)"))
            }
            "Definir NOT NULL" if regular && column.nullable => {
                Ok(format!("{alter} ({id} NOT NULL)"))
            }
            _ => Err("Escolha uma operação aplicável a esta coluna.".into()),
        }
    }

    pub(super) fn field_controls(&mut self, ui: &mut Ui, catalog: &Catalog, kind: &str) {
        if kind == "COLUMN" {
            self.fields[0].show(ui, catalog, false);
            return;
        }
        let mut remove = None;
        ui.horizontal(|ui| {
            ui.strong("Colunas");
            if ui::action(ui, Icon::Plus, "Adicionar coluna", ui::Kind::Outline).clicked() {
                self.fields.push(Field::default());
            }
        });
        let allow_remove = self.fields.len() > 1;
        for (i, col) in self.fields.iter_mut().enumerate() {
            ui.separator();
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("{}", i + 1));
                    if allow_remove && ui::tool(ui, Icon::Trash2, "Excluir coluna do rascunho") {
                        remove = Some(i);
                    }
                    ui.vertical(|ui| col.show(ui, catalog, true));
                });
            });
        }
        if let Some(i) = remove {
            self.fields.remove(i);
        }
    }

    pub(super) fn edit_controls(&mut self, ui: &mut Ui, catalog: &Catalog, spec: &Design) {
        let mut choices = vec!["Nome", "Comentário"];
        if let Some(col) = &spec.column {
            ui.label(format!(
                "{}  ·  {}  ·  {}",
                col.data_type,
                if col.nullable { "NULL" } else { "NOT NULL" },
                if col.primary_key { "PK" } else { "Coluna" }
            ));
            if col.details.identity.is_empty() && col.details.generated.is_empty() {
                choices.extend(["Tipo", "Padrão"]);
                if !col.primary_key {
                    choices.push(if col.nullable {
                        "Definir NOT NULL"
                    } else {
                        "Permitir NULL"
                    });
                }
            }
        } else {
            if !catalog.oracle_legacy {
                choices.push("Tablespace");
            }
            if !catalog.oracle_legacy || catalog.server_version_num >= 110000 {
                choices.extend(["Somente leitura", "Leitura e escrita"]);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Alterar");
            choice(ui, "alter", &mut self.mode, &choices);
            match self.mode {
                "Nome" => {
                    ui.text_edit_singleline(&mut self.new_name);
                }
                "Tipo" => self.fields[0].type_picker(ui, catalog),
                "Padrão" => {
                    ui.add(
                        TextEdit::singleline(&mut self.source)
                            .hint_text("Em branco remove o padrão"),
                    );
                }
                "Tablespace" => {
                    if let Some(opts) = spec.options.as_ref() {
                        ui.label(format!("Atual  ·  {}", opts.tablespace));
                    }
                    controls::picker(
                        ui,
                        "Destino",
                        &mut self.other_table,
                        catalog
                            .sections
                            .get("Espaços de tabelas")
                            .into_iter()
                            .flatten()
                            .map(String::as_str),
                    );
                }
                _ => {}
            }
        });
        if self.mode == "Comentário" {
            ui.add(
                TextEdit::multiline(&mut self.note)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Em branco remove o comentário"),
            );
        }
    }
}
