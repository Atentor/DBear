//! SQL Server designer. A form targets one existing object or creates one
//! new object. Procedures, functions and triggers own their entire T-SQL batch.
use super::{
    Catalog, DbObject, Design,
    fields::{choice, columns, input, table},
    sql::{expression_for, view_query_for},
    window::{field, section},
};
use database::{
    CatalogScope, Column, ObjectKind,
    mssql_sql::{self, literal, quote_ident},
};
use egui::{ComboBox, TextEdit, Ui};
use sqlparser::dialect::MsSqlDialect;
#[cfg(test)]
mod tests;

type Sql = Result<String, String>;
fn id(name: &str) -> Sql {
    if name.trim().is_empty()
        || name.ends_with(' ')
        || name.contains('\0')
        || name.encode_utf16().count() > 128
    {
        return Err("Informe um nome de até 128 unidades UTF-16 sem espaços finais.".into());
    }
    Ok(quote_ident(name))
}
fn qualified(schema: &str, name: &str) -> Sql {
    Ok(format!("{}.{}", id(schema)?, id(name)?))
}
fn expression(source: &str) -> Sql {
    expression_for(&MsSqlDialect {}, source)
}

const TYPES: &[&str] = &[
    "bigint",
    "binary",
    "bit",
    "char",
    "date",
    "datetime",
    "datetime2",
    "datetimeoffset",
    "decimal",
    "float",
    "geography",
    "geometry",
    "hierarchyid",
    "image",
    "int",
    "money",
    "nchar",
    "ntext",
    "numeric",
    "nvarchar",
    "real",
    "rowversion",
    "smalldatetime",
    "smallint",
    "smallmoney",
    "sql_variant",
    "sysname",
    "text",
    "time",
    "timestamp",
    "tinyint",
    "uniqueidentifier",
    "varbinary",
    "varchar",
    "xml",
];
fn data_type(text: &str, catalog: &Catalog) -> Sql {
    let text = text.trim();
    for ty in &catalog.field_types {
        if !ty.schema.is_empty() {
            let q = qualified(&ty.schema, &ty.name)?;
            if text == q {
                return Ok(q);
            }
        }
    }
    let value = text.to_ascii_lowercase();
    let (name, params) = match value.split_once('(') {
        None => (value.as_str(), None),
        Some((ty, tail)) => (
            ty.trim_end(),
            Some(
                tail.strip_suffix(')')
                    .ok_or("Feche os parênteses do tipo.")?
                    .trim(),
            ),
        ),
    };
    if !TYPES.contains(&name) {
        return Err("Selecione um tipo do SQL Server.".into());
    }
    let Some(args) = params else {
        if matches!(
            name,
            "binary" | "char" | "varchar" | "varbinary" | "nchar" | "nvarchar"
        ) {
            return Err(
                "Informe o tamanho do tipo. Sem tamanho, o SQL Server usaria apenas uma posição."
                    .into(),
            );
        }
        return Ok(name.into());
    };
    let number = |s: &str, max: u16, min: u16| {
        s.trim()
            .parse::<u16>()
            .ok()
            .filter(|n| *n >= min && *n <= max)
            .ok_or("Parâmetros do tipo inválidos.")
    };
    let args = match name {
        "varchar" | "nvarchar" | "varbinary" if args == "max" => "max".into(),
        "char" | "varchar" | "binary" | "varbinary" => number(args, 8000, 1)?.to_string(),
        "nchar" | "nvarchar" => number(args, 4000, 1)?.to_string(),
        "datetime2" | "datetimeoffset" | "time" => number(args, 7, 0)?.to_string(),
        "float" => number(args, 53, 1)?.to_string(),
        "numeric" | "decimal" => {
            let (p, s) = args.split_once(',').unwrap_or((args, "0"));
            let precision = number(p, 38, 1)?;
            format!("{precision},{}", number(s, precision, 0)?)
        }
        _ => return Err("O tipo selecionado não aceita parâmetros.".into()),
    };
    Ok(format!("{name}({args})"))
}

fn type_field(ui: &mut Ui, value: &mut String, catalog: &Catalog) {
    field(ui, "Tipo", |ui| {
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("mssql_type")
                .selected_text("Tipos")
                .show_ui(ui, |ui| {
                    for &name in TYPES {
                        let example = match name {
                            "decimal" => "decimal(18,2)",
                            "numeric" => "numeric(18,2)",
                            "nvarchar" => "nvarchar(255)",
                            "varchar" => "varchar(255)",
                            "varbinary" => "varbinary(max)",
                            "binary" => "binary(16)",
                            "char" => "char(1)",
                            "nchar" => "nchar(1)",
                            _ => name,
                        };
                        ui.selectable_value(value, example.into(), example);
                    }
                    for ty in &catalog.field_types {
                        if !ty.schema.is_empty()
                            && let Ok(q) = qualified(&ty.schema, &ty.name)
                        {
                            ui.selectable_value(value, q.clone(), q);
                        }
                    }
                });
            ui.add(TextEdit::singleline(value).desired_width(f32::INFINITY));
        });
    });
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    ty: String,
    nullable: bool,
    identity: bool,
    seed: String,
    step: String,
    pk: bool,
    default: String,
    formula: String,
    persisted: bool,
}
impl Default for Field {
    fn default() -> Self {
        Self {
            name: String::new(),
            ty: "nvarchar(255)".into(),
            nullable: true,
            identity: false,
            seed: "1".into(),
            step: "1".into(),
            pk: false,
            default: String::new(),
            formula: String::new(),
            persisted: false,
        }
    }
}
impl Field {
    fn definition(&self, catalog: &Catalog, name: &str, original: Option<&Column>) -> Sql {
        let n = id(name)?;
        if original.is_none() && !self.formula.trim().is_empty() {
            if self.identity || !self.default.trim().is_empty() || self.pk {
                return Err("Uma expressão calculada não pode usar estes campos de chave, padrão ou IDENTITY.".into());
            }
            let persisted = if self.persisted { " PERSISTED" } else { "" };
            return Ok(format!(
                "{n} AS ({}){persisted}",
                expression(&self.formula)?
            ));
        }
        let ty = data_type(&self.ty, catalog)?;
        let mut def = format!("{n} {ty}");
        if let Some(c) = original {
            if !c.details.generated.is_empty() {
                return Err("Use o editor SQL para alterar colunas geradas.".into());
            }
            if c.primary_key && self.nullable {
                return Err("Uma chave primária exige NOT NULL.".into());
            }
            if !c.details.type_schema.is_empty()
                && matches!(
                    ty.split('(').next(),
                    Some("char" | "nchar" | "varchar" | "nvarchar")
                )
            {
                // COLLATE expects an unquoted server collation name.
                let collation = &c.details.type_schema;
                if !collation
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err("A collation da coluna não é válida.".into());
                }
                def.push_str(&format!(" COLLATE {collation}"));
            }
        } else if self.identity {
            if !self.default.trim().is_empty() {
                return Err("IDENTITY não permite valor padrão.".into());
            }
            if !matches!(
                ty.as_str(),
                "tinyint" | "smallint" | "int" | "bigint" | "decimal" | "numeric"
            ) && !(ty.ends_with(",0)")
                && (ty.starts_with("decimal(") || ty.starts_with("numeric(")))
            {
                return Err(
                    "Para IDENTITY use um inteiro, numeric ou decimal sem casas decimais.".into(),
                );
            }
            let seed = self
                .seed
                .trim()
                .parse::<i64>()
                .map_err(|_| "Informe o início de IDENTITY.")?;
            let step = self
                .step
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|i| *i != 0)
                .ok_or("Use um incremento de IDENTITY diferente de zero.")?;
            def.push_str(&format!(" IDENTITY({seed},{step})"));
        }
        def.push_str(if self.nullable && !self.pk && !self.identity {
            " NULL"
        } else {
            " NOT NULL"
        });
        if original.is_none() && !self.default.trim().is_empty() {
            def.push_str(&format!(" DEFAULT ({})", expression(&self.default)?));
        }
        Ok(def)
    }
    fn show(&mut self, ui: &mut Ui, kind: &str, catalog: &Catalog) {
        if kind == "TABLE" {
            input(ui, "Nome da coluna", &mut self.name, "");
        }
        let edit = kind == "EDIT COLUMN";
        if !edit {
            input(
                ui,
                "Expressão calculada (opcional)",
                &mut self.formula,
                "Ex. quantidade * preco",
            );
            if !self.formula.is_empty() {
                ui.checkbox(&mut self.persisted, "PERSISTED");
                return;
            }
        }
        type_field(ui, &mut self.ty, catalog);
        ui.horizontal_wrapped(|ui| {
            if !edit {
                ui.checkbox(&mut self.pk, "Chave primária");
                ui.checkbox(&mut self.identity, "IDENTITY");
            }
            if !self.pk && !self.identity {
                ui.checkbox(&mut self.nullable, "Aceita NULL");
            }
        });
        if !edit && self.identity {
            input(ui, "Valor inicial", &mut self.seed, "1");
            input(ui, "Incremento", &mut self.step, "1");
        } else if !edit {
            input(ui, "DEFAULT", &mut self.default, "Ex. SYSUTCDATETIME()");
        }
        if edit {
            ui.weak("ALTER COLUMN mantém a identidade e as restrições existentes. Para trocar o padrão, edite a restrição DEFAULT.");
        }
    }
}

fn selected(t: &DbObject, names: &[String]) -> Sql {
    if names.is_empty()
        || names
            .iter()
            .any(|name| !t.columns.iter().any(|c| &c.name == name))
    {
        return Err("Selecione colunas existentes.".into());
    }
    Ok(names
        .iter()
        .map(|n| quote_ident(n))
        .collect::<Vec<_>>()
        .join(", "))
}

fn description(schema: &str, table: &DbObject, column: Option<&Column>, comment: &str) -> Sql {
    if comment.encode_utf16().count() > 3750 {
        return Err(
            "O comentário ultrapassa o limite de 7.500 bytes das propriedades estendidas.".into(),
        );
    }
    let old = column
        .map(|col| col.details.comment.as_str())
        .or_else(|| table.table_options.as_ref().map(|o| o.comment.as_str()))
        .ok_or("Reabra o objeto no Explorador.")?;
    let (minor, level) = column.map_or((0, String::new()), |col| {
        (
            col.details.attnum,
            format!(
                ", @level2type=N'COLUMN', @level2name={}",
                literal(&col.name)
            ),
        )
    });
    let args = format!(
        "@name=N'MS_Description', @value={}, @level0type=N'SCHEMA', @level0name={}, @level1type=N'TABLE', @level1name={}{}",
        literal(comment),
        literal(schema),
        literal(&table.name),
        level
    );
    // Compare the exact UTF-16 value. A case-insensitive database collation
    // must not hide changes made by another editor between open and apply.
    let key = format!(
        "class=1 AND major_id={} AND minor_id={minor} AND name=N'MS_Description'",
        table.oid
    );
    Ok(format!("IF CONVERT(varbinary(max),ISNULL((SELECT CONVERT(nvarchar(4000),value) FROM sys.extended_properties WHERE {key}),N'')) <> CONVERT(varbinary(max),{})
    THROW 50000,N'O comentário mudou no servidor. Reabra o objeto.',1;
IF EXISTS (SELECT 1 FROM sys.extended_properties WHERE {key})
    EXEC sys.sp_updateextendedproperty {args}
ELSE
    EXEC sys.sp_addextendedproperty {args}",literal(old)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SqlServerForm {
    fields: Vec<Field>,
    source: String,
    mode: &'static str,
    timing: &'static str,
    selected: Vec<String>,
    descending: std::collections::BTreeSet<String>,
    included: Vec<String>,
    target: String,
    references: Vec<String>,
    on_delete: &'static str,
    on_update: &'static str,
    increment: String,
}

impl SqlServerForm {
    pub(super) fn new(d: &Design) -> Self {
        let mut f = Field::default();
        if let Some(col) = &d.column {
            f.ty = col.data_type.clone();
            f.name = col.name.clone();
            f.nullable = col.nullable;
            f.identity = !col.details.identity.is_empty();
            f.pk = col.primary_key;
        } else if d.kind == "TABLE" {
            f.name = "id".into();
            f.ty = "int".into();
            f.identity = true;
            f.pk = true;
            f.nullable = false;
        }
        let source = match d.kind {
            "VIEW" => "SELECT 1 AS valor".to_owned(),
            "PROCEDURE" => {
                "@valor int\nAS\nBEGIN\n    SET NOCOUNT ON;\n    SELECT @valor AS valor;\nEND"
                    .into()
            }
            "FUNCTION" => "(@valor int)\nRETURNS int\nAS\nBEGIN\n    RETURN @valor;\nEND".into(),
            "TRIGGER" => {
                "BEGIN\n    SET NOCOUNT ON;\n    -- Use as tabelas inserted e deleted.\nEND".into()
            }
            "SEQUENCE" => "1".into(),
            "TYPE" => "nvarchar(100)".into(),
            "EDIT COLUMN" => d
                .column
                .as_ref()
                .map(|c| c.details.comment.clone())
                .unwrap_or_default(),
            "EDIT TABLE" => d
                .options
                .as_ref()
                .map(|o| o.comment.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        Self {
            fields: vec![f],
            source,
            mode: match d.kind {
                "CONSTRAINT" => "UNIQUE",
                "TRIGGER" => "INSERT",
                "EDIT TABLE" => "Comentário",
                "EDIT COLUMN" => "Tipo e nulabilidade",
                _ => "NONCLUSTERED",
            },
            timing: "AFTER",
            selected: vec![],
            descending: Default::default(),
            included: vec![],
            target: String::new(),
            references: vec![],
            on_delete: "NO ACTION",
            on_update: "NO ACTION",
            increment: "1".into(),
        }
    }
    pub(super) fn reset_selection(&mut self) {
        self.selected.clear();
        self.descending.clear();
        self.included.clear();
    }
    pub(super) fn target_scope(&self, catalog: &Catalog, schema: &str) -> Option<CatalogScope> {
        let t = table(catalog, schema, &self.target)?;
        Some(CatalogScope::Object(
            schema.into(),
            t.kind,
            t.oid,
            t.name.clone(),
        ))
    }
    pub(super) fn sql(
        &self,
        d: &Design,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Sql {
        let n = id(name)?;
        // Even with an explicit [schema], SQL Server creates #tables and
        // #procedures in tempdb. A workspace draft targets a permanent object.
        if matches!(d.kind, "TABLE" | "PROCEDURE") && name.starts_with('#') {
            return Err("Nomes iniciados por # criam objetos temporários. Use o editor SQL para trabalhar com tempdb.".into());
        }
        let q = qualified(schema, name)?;
        let source = self.source.trim();
        let sql = match d.kind {
            "DATABASE" => format!("CREATE DATABASE {n}"),
            "SCHEMA" => format!("CREATE SCHEMA {n}"),
            "TYPE" => format!("CREATE TYPE {q} FROM {}", data_type(source, catalog)?),
            "SEQUENCE" => {
                let start = source
                    .parse::<i64>()
                    .map_err(|_| "Informe o valor inicial.")?;
                let increment = self
                    .increment
                    .trim()
                    .parse::<i64>()
                    .ok()
                    .filter(|i| *i != 0)
                    .ok_or("Informe um incremento inteiro diferente de zero.")?;
                format!("CREATE SEQUENCE {q} AS bigint START WITH {start} INCREMENT BY {increment}")
            }
            "SYNONYM" => {
                let dest = qualified(schema, &self.target)?;
                format!("CREATE SYNONYM {q} FOR {dest}")
            }
            "VIEW" => format!(
                "CREATE VIEW {q} AS\n{}",
                view_query_for(&MsSqlDialect {}, source)?
            ),
            "PROCEDURE" | "FUNCTION" => {
                if source.is_empty() {
                    return Err("Informe a assinatura e o corpo do módulo.".into());
                }
                format!("CREATE {} {q}\n{source}", d.kind)
            }
            "TABLE" => {
                let mut lines = vec![];
                let mut keys = vec![];
                let mut names = std::collections::HashSet::new();
                if self.fields.iter().filter(|f| f.identity).count() > 1 {
                    return Err("Use somente uma coluna IDENTITY.".into());
                }
                for f in &self.fields {
                    if !names.insert(&f.name) {
                        return Err("Há nomes de colunas repetidos.".into());
                    }
                    lines.push(f.definition(catalog, &f.name, None)?);
                    if f.pk {
                        keys.push(id(&f.name)?);
                    }
                }
                if !keys.is_empty() {
                    lines.push(format!("PRIMARY KEY ({})", keys.join(", ")));
                }
                format!("CREATE TABLE {q} (\n    {}\n)", lines.join(",\n    "))
            }
            kind => {
                let p = table(catalog, schema, relation)
                    .filter(|t| d.parent.is_none_or(|oid| t.oid == oid))
                    .ok_or("Selecione uma tabela no catálogo atual.")?;
                let t = qualified(schema, relation)?;
                let alter = format!("ALTER TABLE {t}");
                match kind {
                    "EDIT TABLE" => {
                        if p.table_options != d.options {
                            return Err("As propriedades mudaram. Reabra a tabela.".into());
                        }
                        if self.mode == "Comentário" {
                            description(schema, p, None, &self.source)?
                        } else {
                            format!("{alter} SET (LOCK_ESCALATION = {})", self.mode)
                        }
                    }
                    "COLUMN" => {
                        if p.columns.iter().any(|c| c.name == name) {
                            return Err("A coluna já existe.".into());
                        }
                        let f = &self.fields[0];
                        if f.identity && p.columns.iter().any(|c| !c.details.identity.is_empty()) {
                            return Err("A tabela já tem uma coluna IDENTITY.".into());
                        }
                        if f.pk && p.columns.iter().any(|c| c.primary_key) {
                            return Err(super::EXISTING_PK.into());
                        }
                        let primary = if f.pk { " PRIMARY KEY" } else { "" };
                        format!(
                            "{alter} ADD {}{primary}",
                            f.definition(catalog, name, None)?
                        )
                    }
                    "EDIT COLUMN" => {
                        let original = d.column.as_ref().ok_or("Selecione a coluna.")?;
                        if name != original.name
                            || !p.columns.iter().any(|c| {
                                c.name == original.name
                                    && c.details == original.details
                                    && c.data_type == original.data_type
                                    && c.nullable == original.nullable
                                    && c.primary_key == original.primary_key
                            })
                        {
                            return Err("A coluna mudou. Reabra a edição.".into());
                        }
                        if self.mode == "Comentário" {
                            description(schema, p, Some(original), &self.source)?
                        } else {
                            format!(
                                "{alter} ALTER COLUMN {}",
                                self.fields[0].definition(catalog, name, Some(original))?
                            )
                        }
                    }
                    "INDEX" => {
                        let store = self.mode.ends_with("COLUMNSTORE");
                        let keys = if self.mode == "CLUSTERED COLUMNSTORE" {
                            String::new()
                        } else {
                            let mut list = selected(p, &self.selected)?;
                            if !store && !self.descending.is_empty() {
                                list = self
                                    .selected
                                    .iter()
                                    .map(|name| {
                                        let order = if self.descending.contains(name) {
                                            " DESC"
                                        } else {
                                            ""
                                        };
                                        format!("{}{order}", quote_ident(name))
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ");
                            }
                            format!(" ({list})")
                        };
                        let mut sql = format!("CREATE {} INDEX {n} ON {t}{keys}", self.mode);
                        if !store && !self.included.is_empty() {
                            if self.included.iter().any(|c| self.selected.contains(c)) {
                                return Err(
                                    "As colunas incluídas não podem repetir colunas da chave."
                                        .into(),
                                );
                            }
                            sql.push_str(&format!(" INCLUDE ({})", selected(p, &self.included)?));
                        }
                        if !source.is_empty() && self.mode.contains("NONCLUSTERED") {
                            sql.push_str(&format!(" WHERE {}", expression(source)?));
                        }
                        sql
                    }
                    "CONSTRAINT" => {
                        let clause = match self.mode {
                            "CHECK" => format!("CHECK ({})", expression(source)?),
                            "DEFAULT" => {
                                if self.selected.len() != 1 {
                                    return Err("Escolha uma única coluna.".into());
                                }
                                format!(
                                    "DEFAULT ({}) FOR {}",
                                    expression(source)?,
                                    selected(p, &self.selected)?
                                )
                            }
                            "PRIMARY KEY" if p.columns.iter().any(|c| c.primary_key) => {
                                return Err(super::EXISTING_PK.into());
                            }
                            k => format!("{k} ({})", selected(p, &self.selected)?),
                        };
                        format!("{alter} ADD CONSTRAINT {n} {clause}")
                    }
                    "FOREIGN KEY" => {
                        let target = table(catalog, schema, &self.target)
                            .ok_or("Selecione a tabela de destino.")?;
                        if self.references.len() != self.selected.len() {
                            return Err(
                                "Selecione o mesmo número de colunas na origem e no destino."
                                    .into(),
                            );
                        }
                        let local = selected(p, &self.selected)?;
                        let refs = selected(target, &self.references)?;
                        let dest = qualified(schema, &self.target)?;
                        format!(
                            "IF ISNULL(OBJECT_ID({}, N'U'),-1) <> {} THROW 50000,N'A tabela de destino mudou. Reabra a edição.',1;\n{alter} ADD CONSTRAINT {n} FOREIGN KEY ({local})\nREFERENCES {dest} ({refs}) ON DELETE {} ON UPDATE {}",
                            literal(&dest),
                            target.oid,
                            self.on_delete,
                            self.on_update
                        )
                    }
                    "TRIGGER" => {
                        if source.is_empty() {
                            return Err("Informe o corpo da trigger.".into());
                        }
                        format!(
                            "CREATE TRIGGER {q} ON {t}\n{} {} AS\n{source}",
                            self.timing, self.mode
                        )
                    }
                    _ => return Err("Operação indisponível no SQL Server.".into()),
                }
            }
        };
        if sql.contains('\0') || mssql_sql::checked_statements(&sql)? != [sql.trim()] {
            return Err("Aplique a definição em um lote sem GO.".into());
        }
        Ok(sql)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        d: &Design,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
    ) {
        let parent = table(catalog, schema, relation);
        let mut editor = None;
        match d.kind {
            "TABLE" | "COLUMN" | "EDIT COLUMN" => {
                if d.kind == "EDIT COLUMN" {
                    choice(
                        ui,
                        "Propriedade",
                        &mut self.mode,
                        &["Tipo e nulabilidade", "Comentário"],
                    );
                    if self.mode == "Comentário" {
                        input(
                            ui,
                            "MS_Description",
                            &mut self.source,
                            "Descrição da coluna",
                        );
                        return;
                    }
                }
                let mut delete = None;
                let count = self.fields.len();
                for (i, f) in self.fields.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        if d.kind == "TABLE" {
                            section(ui, &format!("Coluna {}", i + 1));
                            if count > 1 && ui.small_button("Remover coluna").clicked() {
                                delete = Some(i);
                            }
                        }
                        f.show(ui, d.kind, catalog);
                    });
                }
                if let Some(i) = delete {
                    self.fields.remove(i);
                }
                if d.kind == "TABLE" && ui.button("+ Adicionar coluna").clicked() {
                    self.fields.push(Field::default());
                }
            }
            "EDIT TABLE" => {
                choice(
                    ui,
                    "Propriedade",
                    &mut self.mode,
                    &["Comentário", "TABLE", "AUTO", "DISABLE"],
                );
                if self.mode == "Comentário" {
                    input(
                        ui,
                        "MS_Description",
                        &mut self.source,
                        "Descrição da tabela",
                    );
                } else {
                    ui.weak("LOCK_ESCALATION controla como o servidor agrupa bloqueios.");
                }
            }
            "INDEX" | "CONSTRAINT" | "FOREIGN KEY" => {
                if d.kind == "INDEX" {
                    choice(
                        ui,
                        "Tipo",
                        &mut self.mode,
                        &[
                            "NONCLUSTERED",
                            "UNIQUE NONCLUSTERED",
                            "CLUSTERED",
                            "UNIQUE CLUSTERED",
                            "NONCLUSTERED COLUMNSTORE",
                            "CLUSTERED COLUMNSTORE",
                        ],
                    );
                } else if d.kind == "CONSTRAINT" {
                    choice(
                        ui,
                        "Restrição",
                        &mut self.mode,
                        &["UNIQUE", "PRIMARY KEY", "CHECK", "DEFAULT"],
                    );
                }
                if !matches!(self.mode, "CHECK" | "CLUSTERED COLUMNSTORE") {
                    columns(ui, "Colunas", parent, &mut self.selected);
                }
                if matches!(self.mode, "CHECK" | "DEFAULT") {
                    input(ui, "Expressão", &mut self.source, "");
                }
                if d.kind == "INDEX" {
                    if !self.mode.ends_with("COLUMNSTORE") && !self.selected.is_empty() {
                        self.descending.retain(|s| self.selected.contains(s));
                        section(ui, "Ordem decrescente (DESC)");
                        ui.horizontal_wrapped(|ui| {
                            for name in &self.selected {
                                let mut desc = self.descending.contains(name);
                                if ui.checkbox(&mut desc, name).changed() {
                                    if desc {
                                        self.descending.insert(name.clone());
                                    } else {
                                        self.descending.remove(name);
                                    }
                                }
                            }
                        });
                    }
                    if self.mode.contains("NONCLUSTERED") {
                        if !self.mode.ends_with("COLUMNSTORE") {
                            columns(ui, "INCLUDE", parent, &mut self.included);
                        }
                        input(ui, "Filtro (opcional)", &mut self.source, "Ex. ativo = 1");
                    } else {
                        self.included.clear();
                        self.source.clear();
                    }
                }
                if d.kind == "FOREIGN KEY" {
                    let before = self.target.clone();
                    field(ui, "Tabela de destino", |ui| {
                        ComboBox::from_id_salt("fk_target")
                            .selected_text(&self.target)
                            .show_ui(ui, |ui| {
                                for t in catalog
                                    .schemas
                                    .iter()
                                    .filter(|s| s.name == schema)
                                    .flat_map(|s| &s.objects)
                                    .filter(|o| o.kind == ObjectKind::Table)
                                {
                                    ui.selectable_value(&mut self.target, t.name.clone(), &t.name);
                                }
                            });
                    });
                    if self.target != before {
                        self.references.clear();
                    }
                    columns(
                        ui,
                        "Colunas de destino",
                        table(catalog, schema, &self.target),
                        &mut self.references,
                    );
                    let actions = &["NO ACTION", "CASCADE", "SET NULL", "SET DEFAULT"];
                    choice(ui, "ON DELETE", &mut self.on_delete, actions);
                    choice(ui, "ON UPDATE", &mut self.on_update, actions);
                }
            }
            "SEQUENCE" => {
                input(ui, "Valor inicial", &mut self.source, "1");
                input(ui, "Incremento", &mut self.increment, "1");
            }
            "TYPE" => type_field(ui, &mut self.source, catalog),
            "SYNONYM" => input(
                ui,
                "Objeto de destino no esquema atual",
                &mut self.target,
                "",
            ),
            "VIEW" => editor = Some("Consulta SELECT"),
            "PROCEDURE" | "FUNCTION" => editor = Some("Parâmetros e corpo T-SQL após o nome"),
            "TRIGGER" => {
                choice(ui, "Momento", &mut self.timing, &["AFTER", "INSTEAD OF"]);
                choice(
                    ui,
                    "Evento",
                    &mut self.mode,
                    &[
                        "INSERT",
                        "UPDATE",
                        "DELETE",
                        "INSERT, UPDATE",
                        "UPDATE, DELETE",
                        "INSERT, UPDATE, DELETE",
                    ],
                );
                editor = Some("Corpo T-SQL após AS");
            }
            "DATABASE" => {
                ui.weak("A criação do banco exige autocommit e nenhuma transação pendente.");
            }
            "SCHEMA" => {
                ui.weak("Para explorar o novo esquema, abra uma conexão vinculada a ele.");
            }
            _ => {}
        }
        if let Some(label) = editor {
            field(ui, label, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.source)
                        .code_editor()
                        .desired_rows(12)
                        .desired_width(f32::INFINITY),
                );
            });
        }
    }
}
