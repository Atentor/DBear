//! Lightweight context for incomplete SQL. An empty token marks the edit site,
//! so references on either side of the caret are available (SELECT … FROM …).
use crate::relations::{RelationList, alias, at, identifier, name};
use crate::sql::{self, Kind};
use database::Engine;
use std::ops::Range;

pub(crate) struct Source {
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
pub(crate) enum Target {
    Expression,
    Relation,
    AliasedRelation,
    Alias,
}

pub(crate) struct Context<'a> {
    pub replace: Range<usize>,
    pub prefix: &'a str,
    pub qualifier: Option<String>,
    pub owner: Option<String>,
    pub sources: Vec<Source>,
    pub target: Target,
    pub previous: &'a str,
    pub next: &'a str,
    pub ctes: Vec<String>,
    pub unqualified: bool,
}

impl<'a> Context<'a> {
    pub fn is_cte(&self, engine: Engine, schema: Option<&str>, name: &str) -> bool {
        schema.is_none()
            && self
                .ctes
                .iter()
                .any(|cte| crate::relations::matches(engine, cte, name))
    }

    pub fn call(&self, engine: Engine) -> bool {
        self.previous.eq_ignore_ascii_case("call")
            || engine == Engine::SqlServer
                && (self.previous.eq_ignore_ascii_case("exec")
                    || self.previous.eq_ignore_ascii_case("execute"))
    }

    pub fn parse(engine: Engine, text: &'a str, cursor: usize) -> Option<Self> {
        let range = sql::command_range(engine, text, cursor);
        let mut tokens = Vec::new();
        let mut offset = range.start;
        let mut replace = cursor..cursor;
        let mut marked = false;
        for (kind, token) in sql::tokens(engine, &text[range]) {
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
                && !crate::dialect::keyword(engine, token)
                && !marked;
            if (start < cursor && cursor <= offset) || at_name_start {
                match kind {
                    Kind::Comment | Kind::Literal | Kind::Number | Kind::Parameter => return None,
                    Kind::Word | Kind::Identifier => {
                        // An unfinished quote can make the scanner consume the
                        // rest of the script. Never replace that trailing SQL.
                        let unfinished = kind == Kind::Identifier
                            && if engine == Engine::SqlServer {
                                !database::mssql_sql::quote_closed(token)
                            } else {
                                token.len() == 1 || !token.ends_with(['"', '`'])
                            };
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
        let qualifier = before.strip_suffix(&["."]).and_then(|parts| {
            parts
                .last()
                .filter(|s| identifier(s))
                .map(|s| name(engine, s))
        });
        let owner = if before.len() >= 4 && before[before.len() - 3] == "." && qualifier.is_some() {
            let raw = before[before.len() - 4];
            identifier(raw).then(|| name(engine, raw))
        } else {
            None
        };
        let previous = if owner.is_some() {
            &before[..before.len() - 4]
        } else if qualifier.is_some() {
            &before[..before.len() - 2]
        } else {
            before
        };
        let mut ctx = Self {
            prefix: &text[replace.start..cursor],
            replace,
            qualifier,
            owner,
            sources: Vec::new(),
            target: Target::Expression,
            previous: previous.last().copied().unwrap_or_default(),
            next: at(&tokens, index + 1),
            ctes: visible_ctes(engine, before),
            unqualified: false,
        };
        ctx.relations(engine, &query_level(engine, &tokens, index));
        Some(ctx)
    }

    fn relations(&mut self, engine: Engine, tokens: &[&str]) {
        let mut list = RelationList::default();
        for (i, token) in tokens.iter().enumerate() {
            if token.is_empty() {
                self.unqualified = list.in_set;
            }
            let Some(source) = list.source(engine, tokens, i) else {
                continue;
            };
            let table = at(tokens, source.table);
            let next = at(tokens, source.table + 1);
            if engine == Engine::SqlServer && source.schema.is_some() && next == "." {
                // A three- or four-part source belongs to a different catalog.
                // Do not interpret its database and schema as a local table.
                continue;
            }
            if table.is_empty() {
                // Editing a source in place must preserve its authored alias.
                self.target = if source.with_alias
                    && !alias(engine, next)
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
            let raw = at(tokens, source.alias);
            if raw.is_empty() && source.with_alias {
                self.target = Target::Alias;
            }
            self.sources.push(Source {
                schema: source.schema.map(|i| name(engine, tokens[i])),
                name: name(engine, table),
                alias: alias(engine, raw).then(|| name(engine, raw)),
            });
        }
    }
}

// A WITH name shadows catalog tables in nested SELECTs and all UNION branches.
// Keep outer names, dropping those introduced inside a completed subquery.
fn visible_ctes(engine: Engine, before: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    let Some(start) = before.iter().position(|t| t.eq_ignore_ascii_case("with")) else {
        return names;
    };
    let mut scopes = Vec::new();
    for (i, &word) in before.iter().enumerate() {
        match word {
            "(" => {
                let cte = (i > start).then(|| cte_before(&before[..i])).flatten();
                scopes.push((names.len(), cte));
                if let Some((raw, recursive)) = cte
                    && (recursive || engine == Engine::SqlServer)
                {
                    names.push(name(engine, raw));
                }
            }
            ")" => {
                if let Some((keep, cte)) = scopes.pop() {
                    names.truncate(keep);
                    if let Some((raw, _)) = cte {
                        names.push(name(engine, raw));
                    }
                }
            }
            _ => {}
        }
    }
    names
}

// Prefix of "WITH [RECURSIVE] name [(columns)] AS [NOT] [MATERIALIZED] (".
fn cte_before<'a>(prefix: &[&'a str]) -> Option<(&'a str, bool)> {
    let mut words = prefix.iter().rev().copied().peekable();
    if words
        .next_if(|s| s.eq_ignore_ascii_case("materialized"))
        .is_some()
    {
        words.next_if(|s| s.eq_ignore_ascii_case("not"));
    }
    words.next_if(|s| s.eq_ignore_ascii_case("as"))?;
    if words.next_if_eq(&")").is_some() {
        words.find(|s| *s == "(")?;
    }
    let raw = words.next()?;
    let prev = words.next()?;
    let recursive = prev.eq_ignore_ascii_case("recursive");
    (identifier(raw) && (recursive || prev == "," || prev.eq_ignore_ascii_case("with")))
        .then_some((raw, recursive))
}

// Keep only the active query block. Parentheses in expressions (e.g. sum(a.))
// keep their enclosing FROM, while a nested SELECT gets its own sources.
fn query_level<'a>(engine: Engine, tokens: &[&'a str], cursor: usize) -> Vec<&'a str> {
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
    let mut select = false;
    let mut level = Vec::new();
    for (i, &token) in tokens.iter().enumerate().skip(start) {
        if token == ")" {
            if depth == 0 {
                break;
            }
            depth -= 1;
        }
        if depth == 0 {
            let next_select = engine == Engine::SqlServer && token.eq_ignore_ascii_case("select");
            if (engine == Engine::Oracle && token.eq_ignore_ascii_case("minus"))
                || next_select && select
                || ["union", "except", "intersect"]
                    .iter()
                    .any(|k| token.eq_ignore_ascii_case(k))
            {
                if i > cursor {
                    break;
                }
                level.clear();
                select = false;
                if !next_select {
                    continue;
                }
            }
            if next_select {
                select = true;
            }
            level.push(token);
        }
        if token == "(" {
            depth += 1;
        }
    }
    level
}
