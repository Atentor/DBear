//! Source positions in one query block, shared by completion and highlighting.
//! The caller keeps the opening and closing parentheses but omits their contents.

use database::Engine;

pub fn matches(engine: Engine, left: &str, right: &str) -> bool {
    left == right || engine == Engine::SqlServer && left.eq_ignore_ascii_case(right)
}

pub fn name(engine: Engine, raw: &str) -> String {
    if let Some(q) = raw.strip_prefix('[')
        && engine == Engine::SqlServer
    {
        return q.strip_suffix(']').unwrap_or(q).replace("]]", "]");
    }
    if let Some(q) = raw.strip_prefix('`')
        && engine == Engine::MySql
    {
        return q.strip_suffix('`').unwrap_or(q).replace("``", "`");
    }
    if let Some(q) = raw.strip_prefix('"') {
        q.strip_suffix('"').unwrap_or(q).replace("\"\"", "\"")
    } else {
        match engine {
            Engine::PostgreSql => raw.to_ascii_lowercase(),
            Engine::Oracle => raw.to_uppercase(),
            Engine::MySql | Engine::SqlServer => raw.to_owned(),
        }
    }
}

pub fn identifier(raw: &str) -> bool {
    raw.starts_with(|c: char| {
        matches!(c, '"' | '`' | '_' | '[' | '#') || c.is_ascii_alphabetic() || !c.is_ascii()
    })
}

pub fn alias(engine: Engine, raw: &str) -> bool {
    identifier(raw) && !crate::dialect::keyword(engine, raw)
}

pub fn at<'a>(tokens: &[&'a str], i: usize) -> &'a str {
    tokens.get(i).copied().unwrap_or(";")
}

#[derive(Default)]
pub struct RelationList {
    in_from: bool,
    pub in_set: bool,
}

pub struct Relation {
    pub schema: Option<usize>,
    pub table: usize,
    pub alias: usize,
    pub with_alias: bool,
}

impl RelationList {
    pub fn source(&mut self, engine: Engine, tokens: &[&str], i: usize) -> Option<Relation> {
        let token = tokens[i];
        if token != "," && !token.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        let with_alias = match tokens[i].to_ascii_uppercase().as_str() {
            "FROM" if i > 0 && tokens[i - 1].eq_ignore_ascii_case("distinct") => return None,
            "STRAIGHT_JOIN" if engine == Engine::MySql => {
                self.in_from = true;
                true
            }
            "APPLY" if engine == Engine::SqlServer => true,
            "FROM" | "JOIN" => {
                self.in_from = true;
                true
            }
            "," if self.in_from => true,
            "UPDATE"
                if i == 0
                    || (engine == Engine::Oracle
                        && i > 0
                        && tokens[i - 1].eq_ignore_ascii_case("begin")) =>
            {
                true
            }
            "INTO"
                if engine == Engine::Oracle
                    && i > 0
                    && tokens[i - 1].eq_ignore_ascii_case("merge") =>
            {
                true
            }
            "INTO"
                if engine == Engine::Oracle
                    && !tokens[..i].iter().any(|w| w.eq_ignore_ascii_case("insert")) =>
            {
                return None;
            }
            "CONNECT" | "START" | "FETCH" if engine == Engine::Oracle => {
                self.in_from = false;
                self.in_set = false;
                return None;
            }
            "USING" if !self.in_from && at(tokens, i + 1) != "(" => true,
            "INTO" | "TABLE" | "VIEW" | "TRUNCATE" | "REFERENCES" => false,
            "SET" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "WINDOW" | "RETURNING" | "LIMIT"
            | "OFFSET" | "VALUES" => {
                self.in_from = false;
                self.in_set = tokens[i].eq_ignore_ascii_case("set");
                return None;
            }
            _ => return None,
        };
        let mut j = i + 1;
        if engine == Engine::MySql && token.eq_ignore_ascii_case("UPDATE") {
            while ["LOW_PRIORITY", "IGNORE"]
                .iter()
                .any(|s| at(tokens, j).eq_ignore_ascii_case(s))
            {
                j += 1;
            }
        }
        if at(tokens, j).eq_ignore_ascii_case("if") {
            j += 1;
            if at(tokens, j).eq_ignore_ascii_case("not") {
                j += 1;
            }
            if at(tokens, j).eq_ignore_ascii_case("exists") {
                j += 1;
            }
        }
        if at(tokens, j).eq_ignore_ascii_case("only")
            || at(tokens, j).eq_ignore_ascii_case("lateral")
        {
            j += 1;
        }
        let schema = if identifier(at(tokens, j)) && at(tokens, j + 1) == "." {
            j += 2;
            Some(j - 2)
        } else {
            None
        };
        let table = j;
        // A subquery or set-returning function is followed by its alias.
        if at(tokens, j) == "(" {
            j += 1;
        } else if at(tokens, j + 1) == "(" {
            j += 2;
        }
        j += 1;
        if at(tokens, j).eq_ignore_ascii_case("as") {
            j += 1;
        }
        Some(Relation {
            schema,
            table,
            alias: j,
            with_alias,
        })
    }
}
