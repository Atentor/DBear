//! The navigator passes the catalog identity, never a pre-filled SQL script.
use database::{Column, DbObject};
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
            "TABLE" => ("Tabela", Icon::Table2),
            "VIEW" => ("View", Icon::Eye),
            "MATERIALIZED VIEW" => ("View materializada", Icon::Layers),
            "FOREIGN TABLE" => ("Tabela estrangeira", Icon::Server),
            "INDEX" => ("Índice", Icon::ListOrdered),
            "FUNCTION" => ("Função", Icon::SquareFunction),
            "PROCEDURE" => ("Procedure", Icon::Braces),
            "PACKAGE" => ("Package", Icon::Folder),
            "PACKAGE BODY" => ("Corpo de package", Icon::Braces),
            "SYNONYM" => ("Sinônimo", Icon::Copy),
            "SEQUENCE" => ("Sequência", Icon::ListOrdered),
            "TYPE" => ("Tipo de dados", Icon::Braces),
            "AGGREGATE" => ("Função agregada", Icon::SquareFunction),
            "EXTENSION" => ("Extensão", Icon::Plus),
            "ROLE" => ("Papel", Icon::Users),
            "PUBLICATION" => ("Publicação", Icon::Folder),
            "SUBSCRIPTION" => ("Assinatura", Icon::Folder),
            "EVENT TRIGGER" => ("Trigger de evento", Icon::DatabaseZap),
            "COLUMN" => ("Coluna", Icon::Columns2),
            "CONSTRAINT" => ("Restrição", Icon::KeyRound),
            "FOREIGN KEY" => ("Chave estrangeira", Icon::KeyRound),
            "TRIGGER" => ("Trigger", Icon::DatabaseZap),
            "POLICY" => ("Política", Icon::Shield),
            "RULE" => ("Regra", Icon::ListChecks),

            "EDIT COLUMN" => ("Editar coluna", Icon::Columns2),
            "EDIT TABLE" => ("Editar tabela", Icon::Table2),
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
