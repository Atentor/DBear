//! Lightweight context for incomplete SQL. An empty token marks the edit site,
//! so references on either side of the caret are available (SELECT … FROM …).
use crate::sql::{self, Kind};
use std::ops::Range;

pub(super) struct Source {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
}

impl Source {
    pub fn qualifier(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Target {
    Expression,
    Relation,
    AliasedRelation,
    Alias,
}

pub(super) struct Context<'a> {
    pub replace: Range<usize>,
    pub prefix: &'a str,
    pub qualifier: Option<String>,
    pub sources: Vec<Source>,
    pub target: Target,
    pub previous: &'a str,
    pub unqualified: bool,
}

fn name(raw: &str) -> String {
    if let Some(q) = raw.strip_prefix('"') {
        q.strip_suffix('"').unwrap_or(q).replace("\"\"", "\"")
    } else {
        raw.to_ascii_lowercase()
    }
}

fn identifier(raw: &str) -> bool {
    raw.starts_with(|c: char| matches!(c, '"' | '_') || c.is_ascii_alphabetic() || !c.is_ascii())
}

fn alias(raw: &str) -> bool {
    identifier(raw) && !crate::keyword(raw)
}

fn at<'a>(tokens: &[&'a str], i: usize) -> &'a str {
    tokens.get(i).copied().unwrap_or(";")
}

impl<'a> Context<'a> {
    pub fn parse(text: &'a str, cursor: usize) -> Option<Self> {
        let range = sql::command_range(text, cursor);
        let mut tokens = Vec::new();
        let mut offset = range.start;
        let mut replace = cursor..cursor;
        let mut marked = false;
        for (kind, token) in sql::tokens(&text[range]) {
            let start = offset;
            offset += token.len();
            if token == ";" {
                if start >= cursor {
                    break;
                }
                tokens.clear();
                continue;
            }
            let at_name_start = start == cursor
                && matches!(kind, Kind::Word | Kind::Identifier)
                && !crate::keyword(token)
                && !marked;
            if (start < cursor && cursor <= offset) || at_name_start {
                match kind {
                    Kind::Comment | Kind::Literal | Kind::Number => return None,
                    Kind::Word | Kind::Identifier => {
                        // An unfinished quote can make the scanner consume the
                        // rest of the script. Never replace that trailing SQL.
                        let unfinished =
                            kind == Kind::Identifier && (token.len() == 1 || !token.ends_with('"'));
                        replace = start..if unfinished { cursor } else { offset };
                        tokens.push("");
                        marked = true;
                        continue;
                    }
                    _ => {}
                }
            }
            if matches!(kind, Kind::Space | Kind::Comment) {
                continue;
            }
            if !marked && start >= cursor {
                tokens.push("");
                marked = true;
            }
            tokens.push(token);
        }
        if !marked {
            tokens.push("");
        }
        let index = tokens.iter().position(|s| s.is_empty())?;
        let before = &tokens[..index];
        let qualifier = before
            .strip_suffix(&["."])
            .and_then(|parts| parts.last().filter(|s| identifier(s)).map(|s| name(s)));
        let previous = if qualifier.is_some() {
            &before[..before.len() - 2]
        } else {
            before
        };
        let mut ctx = Self {
            prefix: &text[replace.start..cursor],
            replace,
            qualifier,
            sources: Vec::new(),
            target: Target::Expression,
            previous: previous.last().copied().unwrap_or_default(),
            unqualified: false,
        };
        ctx.relations(&query_level(&tokens, index));
        Some(ctx)
    }

    fn relations(&mut self, tokens: &[&str]) {
        let mut in_from = false;
        let mut set = false;
        for (i, token) in tokens.iter().enumerate() {
            if token.is_empty() {
                self.unqualified = set;
            }
            let with_alias = match token.to_ascii_uppercase().as_str() {
                "FROM" | "JOIN" => {
                    in_from = true;
                    true
                }
                "," if in_from => true,
                "UPDATE" if i == 0 => true,
                "USING" if !in_from && at(tokens, i + 1) != "(" => true,
                "INTO" | "TABLE" | "TRUNCATE" | "REFERENCES" => false,
                "SET" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "WINDOW" | "RETURNING"
                | "LIMIT" | "OFFSET" | "VALUES" => {
                    in_from = false;
                    set = token.eq_ignore_ascii_case("set");
                    continue;
                }
                _ => continue,
            };
            let mut j = i + 1;
            if at(tokens, j).eq_ignore_ascii_case("only")
                || at(tokens, j).eq_ignore_ascii_case("lateral")
            {
                j += 1;
            }
            let schema = if identifier(at(tokens, j)) && at(tokens, j + 1) == "." {
                j += 2;
                Some(name(tokens[j - 2]))
            } else {
                None
            };
            let table = at(tokens, j);
            let next = at(tokens, j + 1);
            if table.is_empty() {
                // Editing a source in place must preserve its authored alias.
                self.target = if with_alias
                    && !alias(next)
                    && !next.eq_ignore_ascii_case("as")
                    && !matches!(next, "(" | ".")
                {
                    Target::AliasedRelation
                } else {
                    Target::Relation
                };
                continue;
            }
            if !identifier(table) && table != "(" {
                continue;
            }
            if next == "(" || table == "(" {
                // Parenthesized subquery or set-returning function.
                j += if table == "(" { 1 } else { 2 };
            }
            j += 1;
            if at(tokens, j).eq_ignore_ascii_case("as") {
                j += 1;
            }
            let raw = at(tokens, j);
            if raw.is_empty() && with_alias {
                self.target = Target::Alias;
            }
            self.sources.push(Source {
                schema,
                name: name(table),
                alias: alias(raw).then(|| name(raw)),
            });
        }
    }
}

// Keep only the active query block. Parentheses in expressions (e.g. sum(a.))
// keep their enclosing FROM, while a nested SELECT gets its own sources.
fn query_level<'a>(tokens: &[&'a str], cursor: usize) -> Vec<&'a str> {
    let mut stack = Vec::new();
    for (i, token) in tokens[..cursor].iter().enumerate() {
        match *token {
            "(" => stack.push(i + 1),
            ")" => {
                stack.pop();
            }
            _ => {}
        }
    }
    let start = stack
        .into_iter()
        .rev()
        .find(|&i| {
            at(tokens, i).eq_ignore_ascii_case("select")
                || at(tokens, i).eq_ignore_ascii_case("with")
        })
        .unwrap_or(0);
    let mut depth = 0;
    let mut level = Vec::new();
    for (i, &token) in tokens.iter().enumerate().skip(start) {
        if token == ")" {
            if depth == 0 {
                break;
            }
            depth -= 1;
        }
        if depth == 0 {
            if ["union", "except", "intersect"]
                .iter()
                .any(|k| token.eq_ignore_ascii_case(k))
            {
                if i > cursor {
                    break;
                }
                level.clear();
            } else {
                level.push(token);
            }
        }
        if token == "(" {
            depth += 1;
        }
    }
    level
}
