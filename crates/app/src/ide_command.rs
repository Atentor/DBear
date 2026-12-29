use database::{Engine, oracle_sql, oracle_sql::Kind, postgres_sql};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Command {
    pub(super) kind: CommandKind,
    pub(super) schema: Option<String>,
    pub(super) name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommandKind {
    Edit,
    Test,
}

pub(super) fn parse_command(input: &str, engine: Engine) -> Result<Command, String> {
    const USAGE: &str = "Use EDIT [schema.]tabela ou TEST [schema.]rotina.";
    let (verb, target) = input.trim().split_once(char::is_whitespace).ok_or(USAGE)?;
    let kind = if verb.eq_ignore_ascii_case("EDIT") {
        CommandKind::Edit
    } else if verb.eq_ignore_ascii_case("TEST") {
        CommandKind::Test
    } else {
        return Err(format!("Comando desconhecido. {USAGE}"));
    };

    let target = target.trim();
    let mut pg = postgres_sql::tokens(target);
    let mut oracle = oracle_sql::tokens(target);
    let mut tokens = std::iter::from_fn(|| match engine {
        Engine::PostgreSql => pg.next(),
        Engine::Oracle => oracle.next(),
    })
    .filter(|(kind, _)| *kind != Kind::Space)
    .peekable();

    let first = identifier(tokens.next(), engine).ok_or(USAGE)?;
    let (schema, name) = if tokens.next_if_eq(&(Kind::Symbol, ".")).is_some() {
        (Some(first), identifier(tokens.next(), engine).ok_or(USAGE)?)
    } else {
        (None, first)
    };
    tokens.next_if_eq(&(Kind::Symbol, ";"));
    if tokens.next().is_some() {
        return Err(USAGE.into());
    }

    Ok(Command { kind, schema, name })
}

fn identifier(token: Option<(Kind, &str)>, engine: Engine) -> Option<String> {
    let (kind, raw) = token?;
    match (kind, engine) {
        (Kind::Word, Engine::PostgreSql) => Some(raw.to_ascii_lowercase()),
        (Kind::Word, Engine::Oracle) if raw.starts_with(char::is_alphabetic) => {
            Some(raw.to_uppercase())
        }
        (Kind::Identifier, _) => {
            let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
            if inner.is_empty() || inner.contains('\0') {
                return None;
            }
            let mut chars = inner.chars().peekable();
            let mut name = String::with_capacity(inner.len());
            while let Some(c) = chars.next() {
                if c == '"' {
                    chars.next_if_eq(&'"')?;
                }
                name.push(c);
            }
            Some(name)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_command_uses_engine_identifier_case() {
        assert_eq!(
            parse_command("edit tbvideos ", Engine::PostgreSql).unwrap(),
            Command {
                kind: CommandKind::Edit,
                schema: None,
                name: "tbvideos".into(),
            }
        );
        assert_eq!(
            parse_command("  EdIt Public . TBVideos$1 ; ", Engine::PostgreSql).unwrap(),
            Command {
                kind: CommandKind::Edit,
                schema: Some("public".into()),
                name: "tbvideos$1".into(),
            }
        );
        assert_eq!(
            parse_command("edit dados.tbvideos#1;", Engine::Oracle).unwrap(),
            Command {
                kind: CommandKind::Edit,
                schema: Some("DADOS".into()),
                name: "TBVIDEOS#1".into(),
            }
        );
    }

    #[test]
    fn test_command_identifies_a_debug_routine() {
        assert_eq!(
            parse_command("tEsT Public.Calculate ", Engine::PostgreSql).unwrap(),
            Command {
                kind: CommandKind::Test,
                schema: Some("public".into()),
                name: "calculate".into(),
            }
        );
        assert_eq!(
            parse_command(" TEST app.\"Próximo Vídeo\";", Engine::Oracle).unwrap(),
            Command {
                kind: CommandKind::Test,
                schema: Some("APP".into()),
                name: "Próximo Vídeo".into(),
            }
        );
    }

    #[test]
    fn quoted_names_preserve_case_spaces_periods_and_escaped_quotes() {
        for engine in Engine::ALL {
            assert_eq!(
                parse_command(r#"EDIT "Dados.Ativos"."Tb ""Vídeos""";"#, engine).unwrap(),
                Command {
                    kind: CommandKind::Edit,
                    schema: Some("Dados.Ativos".into()),
                    name: "Tb \"Vídeos\"".into(),
                }
            );
        }
    }

    #[test]
    fn rejects_missing_invalid_or_extra_tokens() {
        for engine in Engine::ALL {
            for invalid in [
                "",
                "edit ",
                "edit\"tbvideos\"",
                "edit public.",
                "edit db.public.tbvideos",
                "edit *",
                "edit 123",
                "edit 'tbvideos'",
                "edit \"\"",
                "edit \"tbvideos",
                "edit \"tbvideos\"\"",
                "edit tbvideos where id = 1",
                "edit tbvideos; edit tbfiles",
                "edit tbvideos;;",
                "test public.calculate()",
                "test public.calculate; select 1",
                "select tbvideos",
            ] {
                assert!(parse_command(invalid, engine).is_err(), "{invalid:?}");
            }
        }
    }
}
