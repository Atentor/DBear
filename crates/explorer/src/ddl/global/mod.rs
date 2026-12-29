//! DDL for the database itself and for objects outside the relation tree.

use super::with_acl;
use crate::menu::literal;

pub(crate) fn query(label: &str, name: &str) -> Option<String> {
    let sql = match label {
        "DATABASE" => with_acl(&format!(
            "{}, {}",
            include_str!("settings.sql"),
            include_str!("database.sql")
        )),
        "SCHEMA" => with_acl(include_str!("schema.sql")),
        "Espaços de tabelas" if !name.starts_with("pg_") => {
            with_acl(include_str!("tablespace.sql"))
        }
        "Servidores estrangeiros" => with_acl(include_str!("server.sql")),
        "Papéis" if !name.starts_with("pg_") => format!(
            "WITH {}\n{}",
            include_str!("settings.sql"),
            include_str!("role.sql")
        ),
        "Extensões" => include_str!("extension.sql").into(),
        "Publicações" => include_str!("publication.sql").into(),
        "Triggers de evento" => include_str!("event_trigger.sql").into(),
        // A subscription cannot be recreated without a private connection string.
        _ => return None,
    };
    Some(sql.replace("$name", &literal(name)))
}

pub(super) fn schema(name_expr: &str) -> String {
    with_acl(include_str!("schema.sql")).replace("$name", name_expr)
}

#[cfg(test)]
mod tests {
    use super::query;

    #[test]
    fn only_recreatable_objects_get_a_script() {
        for (label, name) in [
            ("Papéis", "pg_read_all_data"),
            ("Espaços de tabelas", "pg_default"),
            ("Assinaturas", "replica"),
            ("Sessões", "118"),
            ("Bloqueios", "118"),
            ("Informações do sistema", "Servidor"),
        ] {
            assert!(query(label, name).is_none());
        }
    }

    #[test]
    fn global_object_names_are_one_literal_even_with_placeholders() {
        for label in [
            "DATABASE",
            "SCHEMA",
            "Papéis",
            "Espaços de tabelas",
            "Extensões",
            "Publicações",
            "Servidores estrangeiros",
            "Triggers de evento",
        ] {
            let sql = query(label, r"$name\'; exemplo").unwrap();
            assert!(sql.contains(r"E'$name\\''; exemplo'"), "{label}");
        }
    }
}
