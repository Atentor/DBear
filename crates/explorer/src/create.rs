//! The navigator passes the catalog identity, never a pre-filled SQL script.
use crate::group;
use database::{Column, DbObject, ObjectKind as Kind};
use theme::Icon;

#[derive(Debug, Clone)]
pub struct Design {
    pub kind: &'static str,
    pub title: &'static str,
    pub icon: Icon,
    pub schema: Option<String>,
    pub relation: Option<String>,
    pub parent: Option<u32>,
    pub column: Option<Column>,
    pub options: Option<database::TableOptions>,
}

impl Design {
    pub fn new(kind: &'static str, schema: Option<&str>, parent: Option<&DbObject>) -> Self {
        let (title, icon) = match kind {
            "DATABASE" => ("Banco de dados", Icon::Database),
            "SCHEMA" => ("Esquema", Icon::Layers),
            "TABLE" => ("Tabela", group(Kind::Table).1),
            "VIEW" => ("View", group(Kind::View).1),
            "MATERIALIZED VIEW" => ("View materializada", group(Kind::MaterializedView).1),
            "FOREIGN TABLE" => ("Tabela estrangeira", group(Kind::ForeignTable).1),
            "INDEX" => ("Índice", group(Kind::Index).1),
            "FUNCTION" => ("Função", group(Kind::Function).1),
            "PROCEDURE" => ("Procedure", group(Kind::Procedure).1),
            "PACKAGE" => ("Package", group(Kind::Package).1),
            "PACKAGE BODY" => ("Corpo de package", group(Kind::PackageBody).1),
            "SYNONYM" => ("Sinônimo", group(Kind::Synonym).1),
            "SEQUENCE" => ("Sequência", group(Kind::Sequence).1),
            "TYPE" => ("Tipo de dados", group(Kind::DataType).1),
            "AGGREGATE" => ("Função agregada", group(Kind::Aggregate).1),
            "EXTENSION" => ("Extensão", Icon::Puzzle),
            "ROLE" => ("Papel", Icon::Users),
            "PUBLICATION" => ("Publicação", Icon::Send),
            "SUBSCRIPTION" => ("Assinatura", Icon::Inbox),
            "EVENT TRIGGER" => ("Trigger de evento", Icon::DatabaseZap),
            "COLUMN" => ("Coluna", Icon::Columns2),
            "CONSTRAINT" => ("Restrição", Icon::KeyRound),
            "FOREIGN KEY" => ("Chave estrangeira", Icon::FolderKey),
            "TRIGGER" => ("Trigger", group(Kind::Trigger).1),
            "EVENT" => ("Evento", group(Kind::Event).1),
            "POLICY" => ("Política", Icon::Shield),
            "RULE" => ("Regra", Icon::ListChecks),

            "EDIT COLUMN" => ("Editar coluna", Icon::Columns2),
            "EDIT TABLE" => ("Editar tabela", group(Kind::Table).1),
            _ => unreachable!("unsupported designer kind"),
        };
        Self {
            kind,
            title,
            icon,
            schema: schema.map(str::to_owned),
            relation: parent.map(|o| o.name.clone()),
            parent: parent.map(|o| o.oid),
            column: None,
            options: parent
                .filter(|_| kind == "EDIT TABLE")
                .and_then(|p| p.table_options.clone()),
        }
    }
}
