//! Build suggestions from the tab's in-memory catalog, only on editing or request.
pub(super) mod context;

use self::context::{Context, Source, Target};
use crate::dialect;
use database::{Catalog, DbObject, Engine, ObjectKind, Schema};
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

pub(super) fn relation(object: &DbObject) -> bool {
    matches!(
        object.kind,
        ObjectKind::Table
            | ObjectKind::ForeignTable
            | ObjectKind::View
            | ObjectKind::MaterializedView
            | ObjectKind::Synonym
    )
}

fn ident(engine: Engine, name: &str) -> String {
    let plain = match engine {
        Engine::PostgreSql => {
            name.starts_with(|c: char| c == '_' || c.is_ascii_lowercase())
                && name.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'$')
                })
        }
        Engine::Oracle => {
            name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.bytes().all(|b| {
                    b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'$' | b'#')
                })
                && !dialect::oracle_type(name)
        }
    };
    if plain && !dialect::keyword(engine, name) {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn next_alias(engine: Engine, sources: &[Source]) -> String {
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
        let normalized = crate::relations::name(engine, &alias);
        if !dialect::keyword(engine, &alias) && !sources.iter().any(|s| s.qualifier() == normalized)
        {
            return alias;
        }
        n += 1;
    }
}

struct Matches<'a> {
    engine: Engine,
    oracle_legacy: bool,
    default_schema: &'a str,
    prefix: String,
    items: Vec<(u8, Item)>,
}

impl Matches<'_> {
    fn resolve<'a>(
        &self,
        schemas: &'a [Schema],
        schema: Option<&str>,
        name: &str,
    ) -> Option<&'a DbObject> {
        let find = |owner: Option<&str>| {
            schemas
                .iter()
                .filter(|s| owner.is_none_or(|ns| ns == s.name))
                .flat_map(|s| &s.objects)
                .find(|o| relation(o) && o.name == name)
        };
        if schema.is_some() {
            return find(schema);
        }
        find(Some(self.default_schema)).or_else(|| match self.engine {
            Engine::PostgreSql => find(None),
            Engine::Oracle => find(Some("PUBLIC")),
        })
    }

    fn implicit(&self, schema: &str) -> bool {
        schema == self.default_schema || (self.engine == Engine::Oracle && schema == "PUBLIC")
    }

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
        let engine = self.engine;
        let suffix = if ctx.target == Target::AliasedRelation {
            format!(" {}", next_alias(engine, &ctx.sources))
        } else {
            String::new()
        };
        for s in schemas {
            if ctx.qualifier.as_ref().is_some_and(|q| *q != s.name) {
                continue;
            }
            if ctx.qualifier.is_none() && !(engine == Engine::Oracle && s.name == "PUBLIC") {
                self.add(&s.name, 2, || Item {
                    insert: format!("{}.", ident(engine, &s.name)),
                    detail: "Esquema".into(),
                    kind: Kind::Schema,
                });
            }
            let qualify = ctx.qualifier.is_none() && !self.implicit(&s.name);
            for obj in s.objects.iter().filter(|o| relation(o)) {
                self.add(&obj.name, u8::from(qualify), || {
                    let (kind, label) = match obj.kind {
                        ObjectKind::View => (Kind::View, "View"),
                        ObjectKind::Synonym => (Kind::Table, "Sinônimo"),
                        ObjectKind::MaterializedView => (Kind::View, "View materializada"),
                        ObjectKind::ForeignTable => (Kind::Table, "Tabela estrangeira"),
                        _ => (Kind::Table, "Tabela"),
                    };
                    let mut insert = ident(engine, &obj.name);
                    if qualify {
                        insert = format!("{}.{insert}", ident(engine, &s.name));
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
        let engine = self.engine;
        for col in &table.columns {
            self.add(&col.name, 1, || {
                let mut insert = ident(engine, &col.name);
                if qualify {
                    insert = format!("{}.{insert}", ident(engine, qualifier));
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
        let engine = self.engine;
        let call = ctx.previous.eq_ignore_ascii_case("call");
        for s in schemas {
            if ctx.qualifier.as_ref().is_some_and(|q| *q != s.name) {
                continue;
            }
            let qualify = ctx.qualifier.is_none() && !self.implicit(&s.name);
            for obj in &s.objects {
                if engine == Engine::Oracle
                    && matches!(obj.kind, ObjectKind::Package | ObjectKind::Sequence)
                {
                    if call && obj.kind == ObjectKind::Sequence {
                        continue;
                    }
                    self.add(&obj.name, 3 + u8::from(qualify), || {
                        let mut insert = format!("{}.", ident(engine, &obj.name));
                        if qualify {
                            insert = format!("{}.{insert}", ident(engine, &s.name));
                        }
                        let kind = if obj.kind == ObjectKind::Package {
                            "Pacote"
                        } else {
                            "Sequência"
                        };
                        Item {
                            insert,
                            detail: format!("{} · {kind}", s.name),
                            kind: Kind::Function,
                        }
                    });
                    continue;
                }
                let Some(name) = obj.routine_name.as_deref() else {
                    continue;
                };
                let plsql = engine == Engine::Oracle
                    && (ctx.previous.eq_ignore_ascii_case("begin") || ctx.previous.is_empty());
                if !plsql && call != (obj.kind == ObjectKind::Procedure) {
                    continue;
                }
                self.add(name, 3 + u8::from(qualify), || Item {
                    insert: if !qualify {
                        ident(engine, name)
                    } else {
                        format!("{}.{}", ident(engine, &s.name), ident(engine, name))
                    },
                    detail: format!("{} · {}", s.name, obj.name),
                    kind: Kind::Function,
                });
            }
        }
    }

    fn oracle_members(&mut self, ctx: &Context<'_>, schemas: &[Schema], q: &str) -> bool {
        let owner = ctx.owner.as_deref().unwrap_or(self.default_schema);
        let obj = schemas
            .iter()
            .filter(|s| s.name == owner)
            .flat_map(|s| &s.objects)
            .find(|o| o.name == q && matches!(o.kind, ObjectKind::Package | ObjectKind::Sequence));
        let Some(obj) = obj else {
            return false;
        };
        let add = |matches: &mut Self, member: &str| {
            matches.add(member, 1, || Item {
                insert: ident(Engine::Oracle, member),
                detail: format!("{owner}.{q}"),
                kind: Kind::Function,
            });
        };
        if obj.kind == ObjectKind::Sequence {
            for member in ["NEXTVAL", "CURRVAL"] {
                add(self, member);
            }
        } else if let Some(routines) = obj.sections.get("Procedimentos") {
            for member in routines {
                add(self, member);
            }
        }
        true
    }

    fn expressions(&mut self, ctx: &Context<'_>, schemas: &[Schema]) {
        let engine = self.engine;
        if engine == Engine::Oracle
            && let Some(q) = &ctx.qualifier
            && (ctx.owner.is_some() || !ctx.sources.iter().any(|s| s.qualifier() == q))
            && self.oracle_members(ctx, schemas, q)
        {
            return;
        }
        if ctx.previous.eq_ignore_ascii_case("call") {
            self.routines(ctx, schemas);
            return;
        }
        if let Some(q) = &ctx.qualifier {
            if let Some(source) = ctx
                .sources
                .iter()
                .find(|s| ctx.owner.is_none() && s.qualifier() == q)
            {
                if let Some(table) = self.resolve(schemas, source.schema.as_deref(), &source.name) {
                    self.columns(table, q, false);
                }
            } else if let Some(table) = self.resolve(schemas, ctx.owner.as_deref(), q) {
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
                    insert: format!("{}.", ident(engine, q)),
                    detail: source.name.clone(),
                    kind: Kind::Alias,
                });
            }
            if let Some(table) = self.resolve(schemas, source.schema.as_deref(), &source.name) {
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
            if self.engine == Engine::Oracle {
                &[
                    "CONNECT", "CROSS", "FETCH", "FULL", "GROUP", "INNER", "JOIN", "LEFT",
                    "OFFSET", "ON", "ORDER", "RIGHT", "SET", "START", "WHERE",
                ]
            } else {
                AFTER_TABLE
            }
        } else {
            dialect::keywords(self.engine)
        };
        for &word in words {
            if ctx.prefix.eq_ignore_ascii_case(word)
                || (self.oracle_legacy
                    && (matches!(
                        word,
                        "OFFSET" | "IDENTITY" | "LATERAL" | "EDITIONABLE" | "NONEDITIONABLE"
                    ) || (ctx.target == Target::Alias && word == "FETCH")))
            {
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
        let engine = self.engine;
        let legacy = self.oracle_legacy;
        let add_builtin = |func: &str| {
            if legacy && (func.starts_with("JSON") || func == "VECTOR") {
                return;
            }
            self.add(func, 3, || Item {
                insert: sql(func),
                detail: "Função".into(),
                kind: Kind::Function,
            });
        };
        match engine {
            Engine::PostgreSql => BUILTINS.iter().copied().for_each(add_builtin),
            Engine::Oracle => dialect::oracle_builtins().for_each(add_builtin),
        }
    }
}

impl Completion {
    #[cfg(test)]
    pub fn suggest(
        text: &str,
        cursor: usize,
        catalog: Option<&Catalog>,
        manual: bool,
    ) -> Option<Self> {
        Self::suggest_for(
            catalog.map_or(Engine::default(), |c| c.engine),
            catalog.is_some_and(|c| c.oracle_legacy),
            text,
            cursor,
            catalog,
            manual,
        )
    }

    pub fn suggest_for(
        engine: Engine,
        oracle_legacy: bool,
        text: &str,
        cursor: usize,
        catalog: Option<&Catalog>,
        manual: bool,
    ) -> Option<Self> {
        let ctx = Context::parse(engine, text, cursor)?;
        if !manual
            && ctx.qualifier.is_none()
            && match ctx.target {
                Target::Expression => {
                    ctx.prefix.is_empty()
                        || dialect::keyword(engine, ctx.prefix)
                        || (ctx.prefix.len() == 1 && ctx.sources.is_empty())
                }
                Target::Alias => {
                    (ctx.prefix.is_empty() && !ctx.previous.eq_ignore_ascii_case("as"))
                        || ctx.prefix.len() == 1
                        || dialect::keyword(engine, ctx.prefix)
                }
                _ => false,
            }
        {
            return None;
        }
        let schemas = catalog.map_or(&[][..], |c| c.schemas.as_slice());
        let default_schema = catalog.map_or("", |c| c.default_schema.as_str());
        let mut matches = Matches {
            engine,
            oracle_legacy: engine == Engine::Oracle && oracle_legacy,
            default_schema: if default_schema.is_empty() && engine == Engine::PostgreSql {
                "public"
            } else {
                default_schema
            },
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
                let alias = next_alias(engine, &ctx.sources);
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
