//! Ctrl+click uses the same tokens and query block as completion. Resolve only
//! the name under the pointer and keep catalog references local to this frame.
use crate::{
    completion::{
        context::{Context, Target},
        relation,
    },
    dialect,
    metadata::Demand,
    relations,
};
use database::{Catalog, CatalogScope, Column, DbObject, Engine, ObjectKind as Kind};
use egui::{
    CursorIcon, Event, Modifiers, PointerButton, Rect, Stroke, TextBuffer, Ui, pos2,
    text::{CCursorRange, CharIndex},
    text_edit::TextEditOutput,
};
use std::ops::Range;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub enum ObjectLink<'a> {
    Schema(&'a str),
    Object(&'a str, &'a DbObject),
    Column(&'a str, &'a DbObject, &'a Column),
}

enum Resolution<T> {
    Link(T),
    Load(CatalogScope),
    Unresolved,
}

impl<T> Resolution<T> {
    fn map<U>(self, map: impl FnOnce(T) -> U) -> Resolution<U> {
        match self {
            Resolution::Link(value) => Resolution::Link(map(value)),
            Resolution::Load(scope) => Resolution::Load(scope),
            Resolution::Unresolved => Resolution::Unresolved,
        }
    }
}

// Never fall back from an explicit owner or pick the first overload by catalog order.
fn find<'a>(
    catalog: &'a Catalog,
    owner: Option<&str>,
    name: &str,
    accepts: impl Fn(&DbObject) -> bool,
) -> Resolution<(&'a str, &'a DbObject)> {
    let default = match (catalog.engine, catalog.default_schema.as_str()) {
        (Engine::PostgreSql, "") => "public",
        (Engine::SqlServer, "") => "dbo",
        (_, schema) => schema,
    };
    let in_schema = |s: &'a database::Schema| {
        s.objects
            .iter()
            .map(move |obj| (s.name.as_str(), obj))
            .filter(|(_, o)| {
                relations::matches(
                    catalog.engine,
                    o.routine_name.as_deref().unwrap_or(&o.name),
                    name,
                ) && accepts(o)
            })
    };
    let mut preferred = catalog
        .schemas
        .iter()
        .filter(|s| relations::matches(catalog.engine, &s.name, owner.unwrap_or(default)))
        .flat_map(in_schema);
    if let Some(first) = preferred.next() {
        if preferred.next().is_some() {
            return Resolution::Unresolved;
        }
        if catalog.engine == Engine::PostgreSql
            && matches!(
                first.1.kind,
                Kind::Function | Kind::Aggregate | Kind::Procedure
            )
            && !catalog.loaded(&CatalogScope::Names)
        {
            let scope = CatalogScope::Lookup {
                schema: Some(first.0.to_owned()),
                name: name.to_owned(),
            };
            if !catalog.loaded(&scope) {
                return Resolution::Load(scope);
            }
        }
        return Resolution::Link(first);
    }
    let scope = CatalogScope::Lookup {
        schema: owner.map(str::to_owned),
        name: name.to_owned(),
    };
    let loaded = catalog.loaded(&scope);
    let missing = || {
        if loaded {
            Resolution::Unresolved
        } else {
            Resolution::Load(scope.clone())
        }
    };
    if owner.is_some() {
        return missing();
    }
    // An incomplete snapshot can show an object in another schema before
    // the database has answered whether the current schema contains its name.
    if !loaded && !catalog.loaded(&CatalogScope::Names) {
        return missing();
    }
    let mut fallback = catalog
        .schemas
        .iter()
        .filter(|s| {
            s.name != default
                && (catalog.engine == Engine::PostgreSql
                    || (catalog.engine == Engine::SqlServer && s.name == "dbo")
                    || (catalog.engine == Engine::Oracle && s.name == "PUBLIC"))
        })
        .flat_map(in_schema);
    match (fallback.next(), fallback.next()) {
        (Some(first), None) => Resolution::Link(first),
        (None, _) => missing(),
        (Some(_), Some(_)) => Resolution::Unresolved,
    }
}

fn resolve<'a>(catalog: &'a Catalog, ctx: &Context<'_>, raw: &str) -> Resolution<ObjectLink<'a>> {
    let engine = catalog.engine;
    let name = relations::name(engine, raw);
    let qualifier = ctx.qualifier.as_deref();
    let previous = ctx.previous.to_ascii_uppercase();
    let source = matches!(ctx.target, Target::Relation | Target::AliasedRelation);
    let lookup = |schema: Option<&str>, table: &str| {
        if ctx.is_cte(engine, schema, table) {
            return Resolution::Unresolved;
        }
        find(catalog, schema, table, relation)
    };
    if ctx.target == Target::Alias || previous == "AS" {
        return Resolution::Unresolved;
    }
    if ctx.next == "." || previous == "SCHEMA" {
        let mut package = Resolution::Unresolved;
        if !source && ctx.next == "." {
            if let Some(s) = ctx.sources.iter().find(|s| {
                relations::matches(engine, s.qualifier(), &name)
                    && qualifier.is_none_or(|q| s.schema.as_deref() == Some(q) && s.alias.is_none())
            }) {
                return lookup(s.schema.as_deref(), &s.name)
                    .map(|(schema, table)| ObjectLink::Object(schema, table));
            }
            if engine == Engine::Oracle {
                package = find(catalog, qualifier, &name, |o| {
                    matches!(o.kind, Kind::Package | Kind::Sequence)
                })
                .map(|(schema, object)| ObjectLink::Object(schema, object));
                if matches!(package, Resolution::Link(_)) {
                    return package;
                }
            }
        }
        if let Some(schema) = catalog
            .schemas
            .iter()
            .find(|s| relations::matches(engine, &s.name, &name) && qualifier.is_none())
        {
            return Resolution::Link(ObjectLink::Schema(&schema.name));
        }
        return package;
    }
    if qualifier.is_none() && dialect::keyword(engine, raw) && !source {
        return Resolution::Unresolved;
    }
    let kind = match previous.as_str() {
        "CALL" | "PROCEDURE" => Some(Kind::Procedure),
        "EXEC" | "EXECUTE" | "PROC" if engine == Engine::SqlServer => Some(Kind::Procedure),
        "FUNCTION" => Some(Kind::Function),
        "AGGREGATE" => Some(Kind::Aggregate),
        "INDEX" => Some(Kind::Index),
        "SEQUENCE" => Some(Kind::Sequence),
        "TYPE" | "DOMAIN" | "::" => Some(Kind::DataType),
        "PACKAGE" => Some(Kind::Package),
        "TRIGGER" => Some(Kind::Trigger),
        "EVENT" if engine == Engine::MySql => Some(Kind::Event),
        "SYNONYM" => Some(Kind::Synonym),
        _ => None,
    };
    if ctx.owner.is_some() && (source || kind.is_some() || ctx.next == "(") {
        return Resolution::Unresolved;
    }
    let reference = if let Some(kind) = kind {
        find(catalog, qualifier, &name, |o| o.kind == kind)
    } else if ctx.next == "("
        && !matches!(
            previous.as_str(),
            "INTO" | "TABLE" | "REFERENCES" | "EXISTS"
        )
    {
        find(catalog, qualifier, &name, |o| {
            matches!(o.kind, Kind::Function | Kind::Aggregate)
                || (engine == Engine::Oracle && o.kind == Kind::Procedure)
        })
    } else if source || previous == "UPDATE" || (previous.is_empty() && ctx.next == ";") {
        lookup(qualifier, &name)
    } else {
        // Resolve columns only through the sources of the current SELECT.
        let mut result = None;
        let mut pending = None;
        for s in &ctx.sources {
            if qualifier.is_some_and(|q| !relations::matches(engine, q, s.qualifier()))
                || ctx
                    .owner
                    .as_ref()
                    .is_some_and(|owner| Some(owner) != s.schema.as_ref() || s.alias.is_some())
            {
                continue;
            }
            match lookup(s.schema.as_deref(), &s.name) {
                Resolution::Link((schema, table)) => {
                    if let Some(column) = table.columns.iter().find(|col| {
                        relations::matches(engine, &col.name, &name)
                            || engine == Engine::MySql && col.name.eq_ignore_ascii_case(&name)
                    }) {
                        if result
                            .replace(ObjectLink::Column(schema, table, column))
                            .is_some()
                        {
                            return Resolution::Unresolved;
                        }
                    } else if pending.is_none() {
                        let scope = CatalogScope::Object(
                            schema.to_owned(),
                            table.kind,
                            table.oid,
                            table.name.clone(),
                        );
                        if !catalog.loaded(&scope) {
                            pending = Some(scope);
                        }
                    }
                }
                Resolution::Load(scope) if pending.is_none() => pending = Some(scope),
                _ => {}
            }
        }
        return if let Some(scope) = pending {
            Resolution::Load(scope)
        } else if let Some(link) = result {
            Resolution::Link(link)
        } else {
            Resolution::Unresolved
        };
    };
    reference.map(|(schema, object)| ObjectLink::Object(schema, object))
}

fn link_context<'t>(catalog: &Catalog, text: &'t str, byte: usize) -> Option<Context<'t>> {
    // Completion expects a caret. Place it just after the actual glyph so the
    // first and last letters are both clickable, without including adjacent space.
    let cursor = byte + text.get(byte..)?.chars().next()?.len_utf8();
    let ctx = Context::parse(catalog.engine, text, cursor)?;
    let raw = &text[ctx.replace.clone()];
    if !ctx.replace.contains(&byte)
        || (raw.starts_with('"') && !raw.ends_with('"'))
        || (raw.starts_with('`') && !raw.ends_with('`'))
        || (catalog.engine == Engine::SqlServer
            && raw.starts_with(['[', '"'])
            && !database::mssql_sql::quote_closed(raw))
    {
        return None;
    }
    Some(ctx)
}

#[cfg(test)]
fn link_at<'a>(
    catalog: &'a Catalog,
    text: &str,
    byte: usize,
) -> Option<(Range<usize>, ObjectLink<'a>)> {
    let ctx = link_context(catalog, text, byte)?;
    match resolve(catalog, &ctx, &text[ctx.replace.clone()]) {
        Resolution::Link(link) => Some((ctx.replace, link)),
        _ => None,
    }
}

pub(super) fn follow<'a>(
    catalog: &'a Catalog,
    text: &str,
    byte: usize,
    demand: &mut Demand,
) -> Option<ObjectLink<'a>> {
    let ctx = link_context(catalog, text, byte)?;
    activate(
        catalog,
        resolve(catalog, &ctx, &text[ctx.replace.clone()]),
        demand,
        byte,
    )
}

fn activate<'a>(
    catalog: &Catalog,
    resolution: Resolution<ObjectLink<'a>>,
    demand: &mut Demand,
    byte: usize,
) -> Option<ObjectLink<'a>> {
    let link = match resolution {
        Resolution::Link(link) => link,
        Resolution::Load(scope) => {
            demand.navigate(scope, byte);
            return None;
        }
        Resolution::Unresolved => return None,
    };
    if let ObjectLink::Object(schema, object) | ObjectLink::Column(schema, object, _) = &link
        && matches!(
            object.kind,
            Kind::Table | Kind::ForeignTable | Kind::View | Kind::MaterializedView | Kind::Package
        )
    {
        let scope = CatalogScope::Object(
            (*schema).to_owned(),
            object.kind,
            object.oid,
            object.name.clone(),
        );
        if !catalog.loaded(&scope) {
            demand.navigate(scope, byte);
            return None;
        }
    }
    Some(link)
}

#[derive(Default)]
pub(super) struct Gesture(Option<Range<usize>>);

fn modifier(m: Modifiers) -> bool {
    (m.ctrl || m.command) && !m.alt && !m.shift
}

struct Glyph<'a> {
    row: &'a egui::epaint::text::PlacedRow,
    column: usize,
    byte: usize,
}

fn glyph_at(out: &TextEditOutput, clip: Rect, pos: egui::Pos2) -> Option<Glyph<'_>> {
    if !clip.contains(pos) {
        return None;
    }
    let local = pos - out.galley_pos;
    let rows = &out.galley.rows;
    let index = rows.partition_point(|r| r.max_y() <= local.y);
    let row = rows.get(index)?;
    if !row.rect().contains(local.to_pos2()) {
        return None;
    }
    let column = row
        .glyphs
        .partition_point(|g| g.pos.x <= local.x - row.pos.x)
        .checked_sub(1)?;
    let offset = rows[..index]
        .iter()
        .map(|r| r.char_count_including_newline().0)
        .sum::<usize>();
    let byte = out
        .galley
        .text()
        .byte_index_from_char_index(CharIndex(offset + column))
        .0;
    Some(Glyph { row, column, byte })
}

pub(super) fn interact<'a>(
    ui: &Ui,
    out: &mut TextEditOutput,
    clip: Rect,
    previous: CCursorRange,
    catalog: &'a Catalog,
    demand: &mut Demand,
    gesture: &mut Gesture,
) -> Option<ObjectLink<'a>> {
    if out.response.changed() || out.response.dragged() {
        *gesture = Gesture::default();
        return None;
    }
    let clicked = out.response.clicked_by(PointerButton::Primary);
    let pressed = !clicked
        && out.response.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_pressed());
    let primary = |is_press| {
        ui.input(|i| {
            i.events.iter().rev().find_map(|event| match *event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: down,
                    modifiers,
                } if down == is_press => Some((pos, modifiers)),
                _ => None,
            })
        })
    };
    let released = primary(false);
    let previous_press = if released.is_some() || pressed {
        gesture.0.take()
    } else {
        None
    };
    let local = |pos| {
        ui.ctx()
            .layer_transform_from_global(out.response.layer_id)
            .map_or(pos, |transform| transform * pos)
    };
    let (pos, action_modifiers) = if clicked || pressed {
        // Use the button event, even after a pointer move or a modifier
        // update in the same frame has changed the current hover state.
        let (pos, modifiers) = if clicked { released? } else { primary(true)? };
        if pressed && !modifier(modifiers) {
            return None;
        }
        (local(pos), modifiers)
    } else {
        if !ui.input(|i| modifier(i.modifiers)) {
            return None;
        }
        (out.response.hover_pos()?, Modifiers::NONE)
    };
    let clip = clip.intersect(out.text_clip_rect);
    let Glyph { row, column, byte } = glyph_at(out, clip, pos)?;
    let text = out.galley.text();
    let ctx = link_context(catalog, text, byte)?;
    let range = &ctx.replace;
    if clicked
        && !modifier(action_modifiers)
        && previous_press.as_ref() != Some(range)
        && !primary(true).is_some_and(|(pos, modifiers)| {
            modifier(modifiers)
                && glyph_at(out, clip, local(pos)).is_some_and(|hit| range.contains(&hit.byte))
        })
    {
        return None;
    }
    let resolution = resolve(catalog, &ctx, &text[range.clone()]);
    if matches!(resolution, Resolution::Unresolved) {
        return None;
    }
    let start = column.saturating_sub(text[range.start..byte].chars().count());
    let end = column + text[byte..range.end].chars().count();
    let point = |column| {
        pos2(
            out.galley_pos.x + row.pos.x + row.x_offset(CharIndex(column)),
            out.galley_pos.y + row.max_y() - 2.,
        )
    };
    ui.painter_at(clip).line_segment(
        [point(start), point(end)],
        Stroke::new(1., ui.visuals().hyperlink_color),
    );
    ui.set_cursor_icon(CursorIcon::PointingHand);
    // TextEdit moves the caret on press, before the click is reported on release.
    if pressed {
        gesture.0 = Some(range.clone());
    }
    if clicked || pressed {
        out.state.cursor.set_char_range(Some(previous));
        out.state.clone().store(ui.ctx(), out.response.id);
    }
    if clicked {
        activate(catalog, resolution, demand, byte)
    } else {
        None
    }
}
