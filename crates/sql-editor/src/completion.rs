//! Build suggestions from the tab's in-memory catalog, only on editing or request.
mod context;

use self::context::{Context, Source, Target};
use database::{Catalog, DbObject, ObjectKind, Schema};
use std::ops::Range;

#[rustfmt::skip]
const AFTER_TABLE: &[&str] = &[
    "AS", "CROSS", "FULL", "GROUP", "INNER", "JOIN", "LEFT", "LIMIT", "ON", "ORDER", "RIGHT",
    "SET", "WHERE",
];

#[rustfmt::skip]
const BUILTINS: &[&str] = &[
    "AVG", "COALESCE", "CONCAT", "COUNT", "DATE_TRUNC", "LENGTH", "LOWER", "MAX", "MIN",
    "NOW", "ROUND", "STRING_AGG", "SUM", "UPPER",
];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Table,
    View,
    Schema,
    Column,
    Alias,
    Function,
    Keyword,
}

pub(super) struct Item {
    pub insert: String,
    pub detail: String,
    pub kind: Kind,
}

pub(super) struct Completion {
    pub replace: Range<usize>,
    pub items: Vec<Item>,
    pub selected: usize,
}

fn relation(object: &DbObject) -> bool {
    matches!(
        object.kind,
        ObjectKind::Table
            | ObjectKind::ForeignTable
            | ObjectKind::View
            | ObjectKind::MaterializedView
    )
}

fn ident(name: &str) -> String {
    if name.starts_with(|c: char| c == '_' || c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'$'))
        && !crate::keyword(name)
    {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn next_alias(sources: &[Source]) -> String {
    // Bijective base 26: a .. z, aa, ab, ...
    let mut n = 0;
    loop {
        let mut index = n;
        let mut alias = String::new();
        loop {
            alias.insert(0, (b'a' + (index % 26) as u8) as char);
            if index < 26 {
                break;
            }
            index = index / 26 - 1;
        }
        if !crate::keyword(&alias) && !sources.iter().any(|s| s.qualifier() == alias) {
            return alias;
        }
        n += 1;
    }
}

fn resolve<'a>(schemas: &'a [Schema], schema: Option<&str>, name: &str) -> Option<&'a DbObject> {
    // The catalog lists public first. Explicit schema names always take precedence.
    schemas
        .iter()
        .filter(|s| schema.is_none_or(|ns| ns == s.name))
        .flat_map(|s| &s.objects)
        .find(|o| relation(o) && o.name == name)
}

struct Matches {
    prefix: String,
    items: Vec<(u8, Item)>,
}

impl Matches {
    fn add(&mut self, name: &str, priority: u8, item: impl FnOnce() -> Item) {
        let mut rank = priority;
        if !name.starts_with(&self.prefix) {
            let lower = name.to_lowercase();
            if !lower.starts_with(&self.prefix) {
                if self.prefix.len() < 2 || !lower.contains(&self.prefix) {
                    return;
                }
                rank += 10;
            }
        }
        self.items.push((rank, item()));
    }

    fn tables(&mut self, ctx: &Context<'_>, schemas: &[Schema]) {
        let suffix = if ctx.target == Target::AliasedRelation {
            format!(" {}", next_alias(&ctx.sources))
        } else {
            String::new()
        };
        for s in schemas {
            if ctx.qualifier.as_ref().is_some_and(|q| *q != s.name) {
                continue;
            }
            if ctx.qualifier.is_none() {
                self.add(&s.name, 2, || Item {
                    insert: format!("{}.", ident(&s.name)),
                    detail: "Esquema".into(),
                    kind: Kind::Schema,
                });
            }
            let qualify = ctx.qualifier.is_none() && s.name != "public";
            for obj in s.objects.iter().filter(|o| relation(o)) {
                self.add(&obj.name, u8::from(qualify), || {
                    let (kind, label) = match obj.kind {
                        ObjectKind::View => (Kind::View, "View"),
                        ObjectKind::MaterializedView => (Kind::View, "View materializada"),
                        ObjectKind::ForeignTable => (Kind::Table, "Tabela estrangeira"),
                        _ => (Kind::Table, "Tabela"),
                    };
                    let mut insert = ident(&obj.name);
                    if qualify {
                        insert = format!("{}.{insert}", ident(&s.name));
                    }
                    insert.push_str(&suffix);
                    Item {
                        insert,
                        detail: format!("{} · {label}", s.name),
                        kind,
                    }
                });
            }
        }
    }

    fn columns(&mut self, table: &DbObject, qualifier: &str, qualify: bool) {
        for col in &table.columns {
            self.add(&col.name, 1, || {
                let mut insert = ident(&col.name);
                if qualify {
                    insert = format!("{}.{insert}", ident(qualifier));
                }
                Item {
                    insert,
                    detail: format!("{qualifier} · {}", col.data_type),
                    kind: Kind::Column,
                }
            });
        }
    }

    fn routines(&mut self, ctx: &Context<'_>, schemas: &[Schema]) {
        let call = ctx.previous.eq_ignore_ascii_case("call");
        for s in schemas {
            if ctx.qualifier.as_ref().is_some_and(|q| *q != s.name) {
                continue;
            }
            for obj in &s.objects {
                let Some(name) = obj.routine_name.as_deref() else {
                    continue;
                };
                if call != (obj.kind == ObjectKind::Procedure) {
                    continue;
                }
                self.add(name, 3, || Item {
                    insert: if s.name == "public" || ctx.qualifier.is_some() {
                        ident(name)
                    } else {
                        format!("{}.{}", ident(&s.name), ident(name))
                    },
                    detail: format!("{} · {}", s.name, obj.name),
                    kind: Kind::Function,
                });
            }
        }
    }

    fn expressions(&mut self, ctx: &Context<'_>, schemas: &[Schema]) {
        if ctx.previous.eq_ignore_ascii_case("call") {
            self.routines(ctx, schemas);
            return;
        }
        if let Some(q) = &ctx.qualifier {
            if let Some(source) = ctx.sources.iter().find(|s| s.qualifier() == q) {
                if let Some(table) = resolve(schemas, source.schema.as_deref(), &source.name) {
                    self.columns(table, q, false);
                }
            } else if let Some(table) = resolve(schemas, None, q) {
                self.columns(table, q, false);
            } else {
                self.tables(ctx, schemas);
                self.routines(ctx, schemas);
            }
            return;
        }
        self.routines(ctx, schemas);
        for source in &ctx.sources {
            let q = source.qualifier();
            if !ctx.unqualified && q != "(" {
                self.add(q, 0, || Item {
                    insert: format!("{}.", ident(q)),
                    detail: source.name.clone(),
                    kind: Kind::Alias,
                });
            }
            if let Some(table) = resolve(schemas, source.schema.as_deref(), &source.name) {
                self.columns(
                    table,
                    q,
                    !ctx.unqualified && (source.alias.is_some() || ctx.sources.len() > 1),
                );
            }
        }
        self.keywords(ctx);
    }

    fn keywords(&mut self, ctx: &Context<'_>) {
        // Keep keywords consistent with the user's casing.
        let sql = |word: &str| {
            if ctx.prefix.starts_with(|c: char| c.is_ascii_lowercase()) {
                word.to_ascii_lowercase()
            } else {
                word.to_owned()
            }
        };
        let words = if ctx.target == Target::Alias {
            AFTER_TABLE
        } else {
            crate::KEYWORDS
        };
        for &word in words {
            if ctx.prefix.eq_ignore_ascii_case(word) {
                continue;
            }
            let rank = match word {
                "SELECT" if ctx.previous.is_empty() => 0,
                "SELECT" | "FROM" | "JOIN" | "WHERE" | "ORDER" | "GROUP" | "INSERT" | "UPDATE"
                | "DELETE" => 2,
                _ => 4,
            };
            self.add(word, rank, || Item {
                insert: sql(word),
                detail: "SQL".into(),
                kind: Kind::Keyword,
            });
        }
        if ctx.target == Target::Alias {
            return;
        }
        for &func in BUILTINS {
            self.add(func, 3, || Item {
                insert: sql(func),
                detail: "Função".into(),
                kind: Kind::Function,
            });
        }
    }
}

impl Completion {
    pub fn suggest(
        text: &str,
        cursor: usize,
        catalog: Option<&Catalog>,
        manual: bool,
    ) -> Option<Self> {
        let ctx = Context::parse(text, cursor)?;
        if !manual
            && ctx.qualifier.is_none()
            && match ctx.target {
                Target::Expression => {
                    ctx.prefix.is_empty()
                        || crate::keyword(ctx.prefix)
                        || (ctx.prefix.len() == 1 && ctx.sources.is_empty())
                }
                Target::Alias => {
                    (ctx.prefix.is_empty() && !ctx.previous.eq_ignore_ascii_case("as"))
                        || ctx.prefix.len() == 1
                        || crate::keyword(ctx.prefix)
                }
                _ => false,
            }
        {
            return None;
        }
        let schemas = catalog.map_or(&[][..], |c| c.schemas.as_slice());
        let mut matches = Matches {
            prefix: ctx
                .prefix
                .trim_start_matches('"')
                .replace("\"\"", "\"")
                .to_lowercase(),
            items: Vec::new(),
        };
        match ctx.target {
            Target::Expression => matches.expressions(&ctx, schemas),
            Target::Alias => {
                let alias = next_alias(&ctx.sources);
                matches.add(&alias, 0, || Item {
                    insert: alias.clone(),
                    detail: "Apelido".into(),
                    kind: Kind::Alias,
                });
                if !ctx.previous.eq_ignore_ascii_case("as") {
                    matches.keywords(&ctx);
                }
            }
            _ => matches.tables(&ctx, schemas),
        }
        if !manual {
            matches.items.retain(|(_, item)| item.insert != ctx.prefix);
        }
        if matches.items.is_empty() {
            return None;
        }
        matches.items.sort_by_key(|(rank, _)| *rank);
        Some(Self {
            replace: ctx.replace,
            items: matches.items.into_iter().map(|(_, item)| item).collect(),
            selected: 0,
        })
    }
}
