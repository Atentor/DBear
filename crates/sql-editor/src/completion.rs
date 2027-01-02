//! Build suggestions from the tab's in-memory catalog, only on editing or request.
pub(super) mod context;
pub(super) mod join;

use self::context::{Context, Source, Target};
use crate::{dialect, metadata::Demand};
use database::{Catalog, DbObject, Engine, ObjectKind, Schema};
use std::{ops::Range, sync::Arc};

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
    pub detail: Arc<str>,
    pub kind: Kind,
}

pub(super) struct Completion {
    pub manual: bool,
    pub replace: Range<usize>,
    pub items: Vec<Item>,
    pub selected: usize,
    pub limited: bool,
}

pub(super) const AUTOMATIC_LIMIT: usize = 128;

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

fn plain_ident(engine: Engine, name: &str) -> bool {
    let plain = match engine {
        Engine::MySql | Engine::SqlServer => {
            name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
                && if engine == Engine::SqlServer {
                    !dialect::mssql_type(&name.to_ascii_uppercase())
                } else {
                    !dialect::mysql_type(&name.to_ascii_uppercase())
                }
        }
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
    plain && !dialect::keyword(engine, name)
}

fn write_ident(target: &mut String, engine: Engine, name: &str) {
    if plain_ident(engine, name) {
        target.push_str(name);
    } else if engine == Engine::MySql {
        target.push_str(&database::mysql_sql::quote_ident(name));
    } else if engine == Engine::SqlServer {
        target.push_str(&database::mssql_sql::quote_ident(name));
    } else {
        target.push('"');
        for ch in name.chars() {
            if ch == '"' {
                target.push(ch);
            }
            target.push(ch);
        }
        target.push('"');
    }
}

fn ident(engine: Engine, name: &str) -> String {
    let mut result = String::with_capacity(name.len() + 2);
    write_ident(&mut result, engine, name);
    result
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
    // Stable buckets for the five priorities, prefix matches before infixes.
    items: [Vec<Item>; 10],
    // Manual requests expose the complete list. Automatic requests omit
    // the exact text already present and retain only the highest ranks.
    omit: Option<&'a str>,
    count: usize,
    limited: bool,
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
                .filter(|s| {
                    owner.is_none_or(|ns| crate::relations::matches(self.engine, ns, &s.name))
                })
                .flat_map(|s| &s.objects)
                .find(|o| relation(o) && crate::relations::matches(self.engine, &o.name, name))
        };
        if schema.is_some() {
            return find(schema);
        }
        find(Some(self.default_schema)).or_else(|| match self.engine {
            Engine::PostgreSql => find(None),
            Engine::Oracle => find(Some("PUBLIC")),
            Engine::MySql => None,
            Engine::SqlServer => find(Some("dbo")),
        })
    }

    fn implicit(&self, schema: &str) -> bool {
        schema == self.default_schema || (self.engine == Engine::Oracle && schema == "PUBLIC")
    }

    /// Later items of equal priority lose ties. Stop before formatting
    /// insertions or details once even the best possible rank cannot fit.
    fn saturated(&mut self, rank: usize) -> bool {
        if self.omit.is_some()
            && self.count == AUTOMATIC_LIMIT
            && self.items[rank + 1..].iter().all(Vec::is_empty)
        {
            self.limited = true;
            return true;
        }
        false
    }

    fn add(&mut self, name: &str, priority: u8, item: impl FnOnce() -> Item) {
        let mut rank = priority as usize;
        if !name.starts_with(&self.prefix) {
            if name.is_ascii() {
                let prefix = self.prefix.as_bytes();
                let bytes = name.as_bytes();
                if !bytes
                    .get(..prefix.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                {
                    if prefix.len() < 2
                        || !bytes
                            .windows(prefix.len())
                            .any(|s| s.eq_ignore_ascii_case(prefix))
                    {
                        return;
                    }
                    rank += 5;
                }
            } else {
                let lower = name.to_lowercase();
                if !lower.starts_with(&self.prefix) {
                    if self.prefix.len() < 2 || !lower.contains(&self.prefix) {
                        return;
                    }
                    rank += 5;
                }
            }
        }
        if self.saturated(rank) {
            return;
        }
        let item = item();
        if self.omit == Some(item.insert.as_str()) {
            return;
        }
        if self.omit.is_some() && self.count == AUTOMATIC_LIMIT {
            // A later prefix match or an implicit schema can outrank an
            // earlier infix match. Evict the least relevant item first.
            self.items
                .iter_mut()
                .rev()
                .find(|b| !b.is_empty())
                .unwrap()
                .pop();
            self.limited = true;
        } else {
            self.count += 1;
        }
        self.items[rank].push(item);
    }

    fn tables(&mut self, ctx: &Context<'_>, schemas: &[Schema]) {
        let engine = self.engine;
        let suffix = if ctx.target == Target::AliasedRelation {
            format!(" {}", next_alias(engine, &ctx.sources))
        } else {
            String::new()
        };
        for s in schemas {
            if self.saturated(0) {
                return;
            }
            if ctx
                .qualifier
                .as_ref()
                .is_some_and(|q| !crate::relations::matches(engine, q, &s.name))
            {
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
            if self.saturated(usize::from(qualify)) {
                continue;
            }
            let owner = if qualify {
                format!("{}.", ident(engine, &s.name))
            } else {
                String::new()
            };
            // At most five distinct labels per schema, even when FROM
            // initially matches every table. Share one string per kind.
            let mut details: [Option<Arc<str>>; 5] = Default::default();
            for obj in &s.objects {
                if self.saturated(usize::from(qualify)) {
                    break;
                }
                if !relation(obj) {
                    continue;
                }
                self.add(&obj.name, u8::from(qualify), || {
                    let (kind, label, slot) = match obj.kind {
                        ObjectKind::View => (Kind::View, "View", 0),
                        ObjectKind::Synonym => (Kind::Table, "Sinônimo", 1),
                        ObjectKind::MaterializedView => (Kind::View, "View materializada", 2),
                        ObjectKind::ForeignTable => (Kind::Table, "Tabela estrangeira", 3),
                        _ => (Kind::Table, "Tabela", 4),
                    };
                    let mut insert =
                        String::with_capacity(owner.len() + obj.name.len() + suffix.len() + 2);
                    insert.push_str(&owner);
                    write_ident(&mut insert, engine, &obj.name);
                    insert.push_str(&suffix);
                    Item {
                        insert,
                        detail: Arc::clone(
                            details[slot]
                                .get_or_insert_with(|| format!("{} · {label}", s.name).into()),
                        ),
                        kind,
                    }
                });
            }
        }
    }

    fn columns(&mut self, table: &DbObject, qualifier: &str, qualify: bool) {
        let engine = self.engine;
        for col in &table.columns {
            if self.saturated(1) {
                break;
            }
            self.add(&col.name, 1, || {
                let mut insert = ident(engine, &col.name);
                if qualify {
                    insert = format!("{}.{insert}", ident(engine, qualifier));
                }
                Item {
                    insert,
                    detail: format!("{qualifier} · {}", col.data_type).into(),
                    kind: Kind::Column,
                }
            });
        }
    }

    fn routines(&mut self, ctx: &Context<'_>, schemas: &[Schema]) {
        let engine = self.engine;
        let call = ctx.call(engine);
        for s in schemas {
            if ctx
                .qualifier
                .as_ref()
                .is_some_and(|q| !crate::relations::matches(engine, q, &s.name))
            {
                continue;
            }
            let qualify =
                ctx.qualifier.is_none() && (!self.implicit(&s.name) || engine == Engine::SqlServer);
            for obj in &s.objects {
                if self.saturated(3 + usize::from(qualify)) {
                    break;
                }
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
                            detail: format!("{} · {kind}", s.name).into(),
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
                    detail: format!("{} · {}", s.name, obj.name).into(),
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
                detail: format!("{owner}.{q}").into(),
                kind: Kind::Function,
            });
        };
        if obj.kind == ObjectKind::Sequence {
            for member in ["NEXTVAL", "CURRVAL"] {
                add(self, member);
            }
        } else if let Some(routines) = obj.sections.get("Procedimentos") {
            for member in routines {
                if self.saturated(1) {
                    break;
                }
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
        if ctx.call(engine) {
            self.routines(ctx, schemas);
            return;
        }
        if let Some(q) = &ctx.qualifier {
            if let Some(source) = ctx.sources.iter().find(|s| {
                ctx.owner.is_none() && crate::relations::matches(engine, s.qualifier(), q)
            }) {
                if ctx.is_cte(engine, source.schema.as_deref(), &source.name) {
                    return;
                }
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
                    detail: source.name.as_str().into(),
                    kind: Kind::Alias,
                });
            }
            if !ctx.is_cte(engine, source.schema.as_deref(), &source.name)
                && let Some(table) = self.resolve(schemas, source.schema.as_deref(), &source.name)
            {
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
            } else if self.engine == Engine::SqlServer {
                &[
                    "APPLY", "AS", "CROSS", "FOR", "FULL", "GROUP", "HAVING", "INNER", "JOIN",
                    "LEFT", "OFFSET", "ON", "OPTION", "ORDER", "OUTER", "PIVOT", "RIGHT", "SET",
                    "UNPIVOT", "WHERE", "WITH",
                ]
            } else if self.engine == Engine::MySql {
                &[
                    "AS",
                    "CROSS",
                    "FOR",
                    "FORCE",
                    "GROUP",
                    "HAVING",
                    "IGNORE",
                    "INNER",
                    "JOIN",
                    "LEFT",
                    "LIMIT",
                    "ON",
                    "ORDER",
                    "PARTITION",
                    "RIGHT",
                    "SET",
                    "STRAIGHT_JOIN",
                    "USE",
                    "WHERE",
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
            Engine::MySql => dialect::mysql_builtins().for_each(add_builtin),
            Engine::SqlServer => dialect::mssql_builtins().for_each(add_builtin),
        }
    }
}

#[cfg(test)]
#[test]
fn saturated_automatic_matches_skip_construction_and_admit_better_ranks() {
    let mut matches = Matches {
        engine: Engine::PostgreSql,
        oracle_legacy: false,
        default_schema: "public",
        prefix: String::new(),
        items: Default::default(),
        omit: Some(""),
        count: 0,
        limited: false,
    };
    let item = || Item {
        insert: "orders".into(),
        detail: "public".into(),
        kind: Kind::Table,
    };
    for _ in 0..AUTOMATIC_LIMIT {
        matches.add("orders", 1, item);
    }
    for priority in 1..5 {
        matches.add("orders", priority, || {
            panic!("built a discarded suggestion")
        });
    }
    matches.add("orders", 0, item);
    assert!(matches.limited);
    assert_eq!(matches.items[0].len(), 1);
    assert_eq!(matches.items[1].len(), AUTOMATIC_LIMIT - 1);
    assert_eq!(
        matches.items.iter().map(Vec::len).sum::<usize>(),
        AUTOMATIC_LIMIT
    );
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

    #[cfg(test)]
    pub fn suggest_for(
        engine: Engine,
        oracle_legacy: bool,
        text: &str,
        cursor: usize,
        catalog: Option<&Catalog>,
        manual: bool,
    ) -> Option<Self> {
        Self::suggest_with(
            engine,
            oracle_legacy,
            text,
            cursor,
            catalog,
            manual,
            &mut Demand::default(),
        )
    }

    pub(super) fn suggest_with(
        engine: Engine,
        oracle_legacy: bool,
        text: &str,
        cursor: usize,
        catalog: Option<&Catalog>,
        manual: bool,
        demand: &mut Demand,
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
        demand.request(engine, catalog, &ctx, manual);
        let schemas = catalog.map_or(&[][..], |c| c.schemas.as_slice());
        let default_schema = catalog.map_or("", |c| c.default_schema.as_str());
        let mut matches = Matches {
            engine,
            oracle_legacy: engine == Engine::Oracle && oracle_legacy,
            default_schema: if default_schema.is_empty() && engine == Engine::PostgreSql {
                "public"
            } else if default_schema.is_empty() && engine == Engine::SqlServer {
                "dbo"
            } else {
                default_schema
            },
            prefix: if engine == Engine::SqlServer && ctx.prefix.starts_with('[') {
                crate::relations::name(engine, ctx.prefix).to_lowercase()
            } else if engine == Engine::MySql {
                ctx.prefix
                    .trim_start_matches('`')
                    .replace("``", "`")
                    .to_lowercase()
            } else {
                ctx.prefix
                    .trim_start_matches('"')
                    .replace("\"\"", "\"")
                    .to_lowercase()
            },
            items: Default::default(),
            omit: (!manual).then_some(ctx.prefix),
            count: 0,
            limited: false,
        };
        if engine == Engine::SqlServer && ctx.prefix.starts_with('@') {
            let batch = crate::sql::command_range(engine, text, cursor);
            let mut names = std::collections::HashSet::new();
            for (kind, raw) in database::mssql_sql::tokens(&text[batch.start..ctx.replace.start]) {
                if kind == crate::sql::Kind::Word
                    && raw.starts_with('@')
                    && !raw.starts_with("@@")
                    && names.insert(raw)
                {
                    matches.add(raw, 0, || Item {
                        insert: raw.into(),
                        detail: "Variável do lote".into(),
                        kind: Kind::Alias,
                    });
                }
            }
        }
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
        let mut buckets = matches.items.into_iter().filter(|b| !b.is_empty());
        let mut items = buckets.next()?;
        for mut bucket in buckets {
            items.append(&mut bucket);
        }
        Some(Self {
            manual,
            replace: ctx.replace,
            items,
            selected: 0,
            limited: matches.limited,
        })
    }
}
