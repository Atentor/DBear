//! Syntax colors from the local scanner. No catalog access or complete SQL required.
use crate::relations::{RelationList, alias, at, identifier, name};
use crate::sql::{self, Kind};
use crate::{FONT_SIZE, dialect};
use database::Engine;
use egui::{Color32, FontId, TextFormat, text::LayoutJob};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Text,
    Comment,
    Keyword,
    Function,
    String,
    Number,
    Constant,
    Parameter,
    Operator,
    DataType,
    Table,
    Column,
    Alias,
    Parenthesis(u8),
}

impl Role {
    fn color(self, dark: bool, palette: &Palette) -> Color32 {
        let tone = |light: u32, night: u32| {
            let c = if dark { night } else { light };
            Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
        };
        match self {
            Self::Text => palette.text,
            Self::Comment => tone(0x606e7d, 0x909eaf),
            Self::Keyword => tone(0x174bc4, 0x80acff),
            Self::Function => tone(0x7526ac, 0xc99aff),
            Self::String => tone(0x266b26, 0x9eda83),
            Self::Number => tone(0xb34307, 0xffa568),
            Self::Constant => tone(0xb01f3c, 0xff8088),
            Self::Parameter => tone(0xa21978, 0xff93d7),
            Self::Operator => tone(0x48476d, 0xbdbedb),
            Self::DataType => tone(0x006788, 0x64d4f5),
            Self::Table => tone(0x00635b, 0x4edcc0),
            Self::Column => tone(0x243349, 0xe1e8f2),
            Self::Alias => tone(0x815800, 0xeaca74),
            Self::Parenthesis(depth) => match depth {
                0 => tone(0x455b76, 0xa5b8d4),
                1 => tone(0x90387f, 0xec9ed2),
                _ => tone(0x00716b, 0x62d6ca),
            },
        }
    }

    fn word(engine: Engine, raw: &str, previous: &str, next: &str) -> Self {
        if engine == Engine::PostgreSql && previous == "::" {
            return Self::DataType;
        }
        if next == "." {
            return Self::Table;
        }
        if previous != "." && !raw.starts_with(['"', '`']) {
            let upper = raw.to_ascii_uppercase();
            let word = upper.as_str();
            match word {
                "TRUE" | "FALSE" | "NULL" => return Self::Constant,
                "PRECISION" if previous.eq_ignore_ascii_case("double") => return Self::DataType,
                "VARYING"
                    if ["character", "char", "bit"]
                        .iter()
                        .any(|t| previous.eq_ignore_ascii_case(t)) =>
                {
                    return Self::DataType;
                }
                "BEFORE"
                | "AFTER"
                | "INSTEAD"
                | "REFERENCING"
                | "COMPOUND"
                | "FOLLOWS"
                | "PRECEDES"
                | "STATEMENT"
                | "INSERTING"
                | "UPDATING"
                | "DELETING"
                | "AUTONOMOUS_TRANSACTION"
                | "EXCEPTION_INIT"
                | "OVERRIDING"
                | "CONSTRUCTOR"
                | "FINAL"
                | "INSTANTIABLE"
                | "STATIC"
                | "OBJECT"
                | "UNDER"
                    if engine == Engine::Oracle =>
                {
                    return Self::Keyword;
                }
                "FOUND" | "NOTFOUND" | "ISOPEN" | "ROWCOUNT" | "BULK_ROWCOUNT"
                | "BULK_EXCEPTIONS"
                    if engine == Engine::Oracle && previous == "%" =>
                {
                    return Self::Keyword;
                }
                "SQLCODE" | "SQLERRM" if engine == Engine::Oracle => return Self::Function,
                _ if engine == Engine::Oracle && dialect::oracle_type(word) => {
                    return Self::DataType;
                }
                "SYSDATE" | "SYSTIMESTAMP" | "ROWNUM" | "CURRENT_DATE" | "CURRENT_TIMESTAMP"
                    if engine == Engine::Oracle =>
                {
                    return Self::Constant;
                }
                _ if engine == Engine::PostgreSql && data_type(word) => return Self::DataType,
                _ if matches!(engine, Engine::SqlServer | Engine::MySql)
                    && word.starts_with('@') =>
                {
                    return Self::Parameter;
                }
                _ if engine == Engine::SqlServer && dialect::mssql_type(word) => {
                    return Self::DataType;
                }
                _ if engine == Engine::MySql && dialect::mysql_type(word) => return Self::DataType,
                "CURRENT_USER" | "CURRENT_DATE" | "CURRENT_TIME" | "CURRENT_TIMESTAMP"
                    if matches!(engine, Engine::MySql | Engine::SqlServer) =>
                {
                    return Self::Constant;
                }
                _ if dialect::keywords(engine).binary_search(&word).is_ok() => {
                    return Self::Keyword;
                }
                _ => {}
            }
        }
        if next == "(" {
            Self::Function
        } else {
            Self::Column
        }
    }
}

#[rustfmt::skip]
fn data_type(word: &str) -> bool {
    matches!(word,
        "SMALLINT" | "INTEGER" | "BIGINT" | "INT" | "INT2" | "INT4" | "INT8" |
        "SMALLSERIAL" | "SERIAL" | "BIGSERIAL" | "SERIAL2" | "SERIAL4" | "SERIAL8" |
        "NUMERIC" | "DECIMAL" | "DEC" | "REAL" | "FLOAT" | "FLOAT4" | "FLOAT8" | "DOUBLE" |
        "MONEY" | "TEXT" | "VARCHAR" | "CHAR" | "CHARACTER" | "BPCHAR" | "BYTEA" |
        "BOOL" | "BOOLEAN" | "BIT" | "VARBIT" | "DATE" | "TIME" | "TIMETZ" | "TIMESTAMP" |
        "TIMESTAMPTZ" | "INTERVAL" | "JSON" | "JSONB" | "JSONPATH" | "XML" | "UUID" |
        "INET" | "CIDR" | "MACADDR" | "MACADDR8" | "TSVECTOR" | "TSQUERY" | "OID" |
        "POINT" | "LINE" | "LSEG" | "BOX" | "PATH" | "POLYGON" | "CIRCLE" |
        "INT4RANGE" | "INT8RANGE" | "NUMRANGE" | "DATERANGE" | "TSRANGE" | "TSTZRANGE" |
        "INT4MULTIRANGE" | "INT8MULTIRANGE" | "NUMMULTIRANGE" | "DATEMULTIRANGE" |
        "TSMULTIRANGE" | "TSTZMULTIRANGE" | "RECORD" | "VOID"
    )
}

// SELECT can refer to aliases declared later in FROM. Keep only this block's
// top-level tokens for source detection, plus qualifiers inside expressions.
#[derive(Default)]
struct Query<'a> {
    depth: usize,
    words: Vec<&'a str>,
    indices: Vec<usize>,
    qualifiers: Vec<(usize, &'a str)>,
}

impl<'a> Query<'a> {
    // Only stand-alone sort/group keys can reference a SELECT output alias.
    // In particular, ORDER BY t.total still denotes an input column.
    fn output_aliases(&self, engine: Engine, roles: &mut [Role]) {
        let mut outputs = HashSet::new();
        let mut selecting = false;
        let mut sorting = false;
        let mut previous = "";
        for (i, &word) in self.words.iter().enumerate() {
            let next = at(&self.words, i + 1);
            if word.eq_ignore_ascii_case("select") {
                selecting = true;
            } else if [
                "from", "into", "where", "group", "order", "limit", "having", "offset",
            ]
            .iter()
            .any(|k| word.eq_ignore_ascii_case(k))
            {
                selecting = false;
                sorting = next.eq_ignore_ascii_case("by");
            } else if selecting && identifier(word) {
                let implicit = (matches!(next, "," | ";") || next.eq_ignore_ascii_case("from"))
                    && (previous == ")" || alias(engine, previous))
                    && roles[self.indices[i]] == Role::Column;
                if (previous.eq_ignore_ascii_case("as") && !dialect::keyword(engine, word))
                    || implicit
                {
                    outputs.insert(name(engine, word));
                    roles[self.indices[i]] = Role::Alias;
                }
            } else if sorting
                && (previous == "," || previous.eq_ignore_ascii_case("by"))
                && !matches!(next, "." | "(")
                && outputs.contains(&name(engine, word))
            {
                roles[self.indices[i]] = Role::Alias;
            }
            previous = word;
        }
    }

    fn finish(&mut self, engine: Engine, roles: &mut [Role], mut parent: Option<&mut Query<'a>>) {
        self.output_aliases(engine, roles);
        let mut list = RelationList::default();
        let mut sources = HashMap::new();
        let words = &self.words;
        let mut paint = |i: usize, role| {
            roles[self.indices[i]] = role;
        };
        for (i, &word) in words.iter().enumerate() {
            if word.eq_ignore_ascii_case("as")
                && i > 0
                && at(words, i + 1) == "("
                && alias(engine, words[i - 1])
            {
                paint(i - 1, Role::Table);
            }
            let Some(source) = list.source(engine, words, i) else {
                continue;
            };
            let table = at(words, source.table);
            if let Some(schema) = source.schema {
                paint(schema, Role::Table);
            }
            if alias(engine, table) && !(source.with_alias && at(words, source.table + 1) == "(") {
                paint(source.table, Role::Table);
            }
            let raw = at(words, source.alias);
            if alias(engine, raw) && (source.with_alias || word.eq_ignore_ascii_case("into")) {
                sources.insert(name(engine, raw), Role::Alias);
                paint(source.alias, Role::Alias);
            } else if parent.is_some() && identifier(table) {
                sources.insert(name(engine, table), Role::Table);
            }
        }
        // A correlated reference may resolve in an enclosing SELECT. A local
        // table or alias with the same name takes precedence.
        if !sources.is_empty() || parent.is_some() {
            for &(i, raw) in &self.qualifiers {
                if let Some(role) = sources.get(&name(engine, raw)) {
                    roles[i] = *role;
                } else if let Some(outer) = &mut parent {
                    outer.qualifiers.push((i, raw));
                }
            }
        }
        self.words.clear();
        self.indices.clear();
        self.qualifiers.clear();
    }
}

// Editor features must agree on which dollar-quoted literals contain code.
// Return just the body, including a routine still missing its closing tag.
pub(super) fn routine_range(text: &str, start: usize, raw: &str) -> Option<Range<usize>> {
    routine_info(text, start, raw).map(|(range, _)| range)
}

// LANGUAGE SQL uses the SQL lexer but does not accept PL/pgSQL templates.
pub(super) fn routine_info(text: &str, start: usize, raw: &str) -> Option<(Range<usize>, bool)> {
    let n = raw.strip_prefix('$')?.find('$')? + 2;
    let scope = sql::command_range(Engine::PostgreSql, text, start);
    let tokens: Vec<_> = sql::tokens(Engine::PostgreSql, &text[scope]).collect();
    let (index, sql_only) = routine(&tokens)?;
    if !std::ptr::eq(tokens[index].1, raw) {
        return None;
    }
    let body = raw[n..].strip_suffix(&raw[..n]).unwrap_or(&raw[n..]);
    Some((start + n..start + n + body.len(), sql_only))
}
// Accept language clauses on either side of the body, including DO's implicit plpgsql.
pub(super) fn routine_body(tokens: &[(Kind, &str)]) -> Option<usize> {
    routine(tokens).map(|(index, _)| index)
}

fn routine(tokens: &[(Kind, &str)]) -> Option<(usize, bool)> {
    if !tokens
        .iter()
        .any(|(kind, raw)| *kind == Kind::Literal && raw.starts_with('$'))
    {
        return None;
    }
    let mut words = tokens
        .iter()
        .enumerate()
        .filter(|(_, (kind, _))| !matches!(kind, Kind::Space | Kind::Comment))
        .map(|(i, &(_, raw))| (i, raw));
    let (_, first) = words.next()?;
    let anonymous = first.eq_ignore_ascii_case("do");
    if first.eq_ignore_ascii_case("create") {
        let (_, mut object) = words.next()?;
        if object.eq_ignore_ascii_case("or") {
            if !words.next()?.1.eq_ignore_ascii_case("replace") {
                return None;
            }
            object = words.next()?.1;
        }
        if !object.eq_ignore_ascii_case("function") && !object.eq_ignore_ascii_case("procedure") {
            return None;
        }
    } else if !anonymous {
        return None;
    }
    let mut body = None;
    let mut sql_only = false;
    let mut depth = 0usize;
    while let Some((i, raw)) = words.next() {
        match raw {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ if depth != 0 => (),
            _ if raw.eq_ignore_ascii_case("language") => {
                let lang = words.next()?.1.trim_matches(['\'', '"']);
                if !lang.eq_ignore_ascii_case("sql") && !lang.eq_ignore_ascii_case("plpgsql") {
                    return None;
                }
                sql_only |= lang.eq_ignore_ascii_case("sql");
            }
            _ if !anonymous && raw.eq_ignore_ascii_case("as") => {
                let (index, literal) = words.next()?;
                if literal.starts_with('$') && tokens[index].0 == Kind::Literal {
                    body = Some(index);
                }
            }
            _ if anonymous && raw.starts_with('$') && tokens[i].0 == Kind::Literal => {
                body = Some(i)
            }
            _ => (),
        }
    }
    Some((body?, sql_only))
}

fn classify(engine: Engine, tokens: &[(Kind, &str)]) -> Vec<Role> {
    use Kind::*;
    let mut roles = vec![Role::Text; tokens.len()];
    let mut query = Query::default();
    let mut parents = Vec::new();
    let mut depth = 0usize;
    let mut previous = "";
    for (i, &(kind, raw)) in tokens.iter().enumerate() {
        if matches!(kind, Space | Comment) {
            if engine == Engine::PostgreSql
                && kind == Space
                && depth == 0
                && sql::blank_lines(raw).is_some()
            {
                query.finish(engine, &mut roles, None);
                previous = "";
            }
            roles[i] = if kind == Comment {
                Role::Comment
            } else {
                Role::Text
            };
            continue;
        }
        let next = tokens[i + 1..]
            .iter()
            .find(|(kind, _)| !matches!(kind, Space | Comment))
            .map_or("", |&(_, raw)| raw);
        if raw == ")" {
            if depth == query.depth
                && let Some(mut parent) = parents.pop()
            {
                query.finish(engine, &mut roles, Some(&mut parent));
                query = parent;
            }
            depth = depth.saturating_sub(1);
        }
        if depth == query.depth {
            query.words.push(raw);
            query.indices.push(i);
        }
        if matches!(kind, Word | Identifier) && next == "." {
            query.qualifiers.push((i, raw));
        }
        roles[i] = match kind {
            Word | Identifier => Role::word(engine, raw, previous, next),
            Literal => Role::String,
            Number => Role::Number,
            Parameter => Role::Parameter,
            Symbol if matches!(raw, "(" | ")") => Role::Parenthesis((depth % 3) as u8),
            Symbol if raw == "::" || "+-*/<>=~!@#%^&|`?:".contains(raw) => Role::Operator,
            _ => Role::Text,
        };
        previous = raw;
        if raw == "(" {
            depth += 1;
            if next.eq_ignore_ascii_case("select") || next.eq_ignore_ascii_case("with") {
                parents.push(std::mem::take(&mut query));
                query.depth = depth;
            }
        } else if raw == ";"
            || (engine == Engine::Oracle
                && depth == query.depth
                && raw.eq_ignore_ascii_case("minus"))
            || (depth == query.depth
                && ["union", "intersect", "except"]
                    .iter()
                    .any(|k| raw.eq_ignore_ascii_case(k)))
        {
            query.finish(engine, &mut roles, parents.last_mut());
        }
    }
    while let Some(mut parent) = parents.pop() {
        query.finish(engine, &mut roles, Some(&mut parent));
        query = parent;
    }
    query.finish(engine, &mut roles, None);
    roles
}

pub fn highlight(text: &str, dark: bool) -> LayoutJob {
    highlight_for(Engine::PostgreSql, text, dark)
}

pub fn highlight_for(engine: Engine, text: &str, dark: bool) -> LayoutJob {
    let font = FontId::new(
        f32::from(theme::FontStyle::DEFAULT_SIZE),
        theme::editor_font().family,
    );
    highlight_with_font(engine, text, dark, font)
}

pub fn highlight_with_font(engine: Engine, text: &str, dark: bool, font: FontId) -> LayoutJob {
    Colors::parse(engine, text).layout(text, 0..text.len(), dark, &font)
}

fn format(palette: &Palette, font: &FontId) -> TextFormat {
    TextFormat {
        font_id: font.clone(),
        line_height: Some(20.0 * (font.size / FONT_SIZE)),
        color: palette.text,
        ..Default::default()
    }
}

pub(super) fn plain(text: String, dark: bool, font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::simple_format(text, format(&Palette::new(dark), font));
    job.keep_trailing_whitespace = true;
    job
}

/// Compact theme-independent runs. Only materialize font sections in the
/// viewport, even when an alias comes from elsewhere in the statement.
pub(super) struct Colors(Vec<(usize, Role)>);

impl Colors {
    pub(super) fn cache_bytes(&self) -> usize {
        self.0.capacity() * size_of::<(usize, Role)>()
    }

    pub(super) fn parse(engine: Engine, text: &str) -> Self {
        let tokens: Vec<_> = sql::tokens(engine, text).collect();
        let roles = classify(engine, &tokens);
        let mut roles = roles.into_iter();
        let mut spans = Vec::with_capacity(tokens.len());
        let mut offset = 0;
        for statement in tokens.split_inclusive(|(_, raw)| *raw == ";") {
            let body = if engine == Engine::PostgreSql {
                routine_body(statement)
            } else {
                None
            };
            for (i, &(_, raw)) in statement.iter().enumerate() {
                let role = roles.next().unwrap();
                if Some(i) == body {
                    // Keep the execution scanner's literal atomic. Only paint its contents as code.
                    let delimiter = &raw[..raw[1..].find('$').unwrap() + 2];
                    let rest = &raw[delimiter.len()..];
                    let code = rest.strip_suffix(delimiter).unwrap_or(rest);
                    offset += delimiter.len();
                    spans.push((offset, Role::String));
                    let inner: Vec<_> = sql::tokens(engine, code).collect();
                    for (&(kind, part), mut color) in inner.iter().zip(classify(engine, &inner)) {
                        if kind == Kind::Word
                            && matches!(color, Role::Column)
                            && dialect::procedural_keyword(part)
                        {
                            color = Role::Keyword;
                        }
                        offset += part.len();
                        spans.push((offset, color));
                    }
                    if code.len() != rest.len() {
                        offset += delimiter.len();
                        spans.push((offset, Role::String));
                    }
                } else {
                    offset += raw.len();
                    spans.push((offset, role));
                }
            }
        }
        Self(spans)
    }

    pub(super) fn layout(
        &self,
        text: &str,
        range: Range<usize>,
        dark: bool,
        font: &FontId,
    ) -> LayoutJob {
        if range.is_empty() {
            return plain(String::new(), dark, font);
        }
        let palette = Palette::new(dark);
        let mut format = format(&palette, font);
        let mut job = LayoutJob {
            text: String::with_capacity(range.len()),
            keep_trailing_whitespace: true,
            ..Default::default()
        };
        let mut at = range.start;
        let start = self.0.partition_point(|&(end, _)| end <= at);
        for &(end, role) in &self.0[start..] {
            let end = end.min(range.end);
            format.color = role.color(dark, &palette);
            job.append(&text[at..end], 0.0, format.clone());
            at = end;
            if at >= range.end {
                break;
            }
        }
        job
    }
}
