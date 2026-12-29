//! Ctrl+click uses the same tokens and query block as completion. Resolve only
//! the name under the pointer and keep catalog references local to this frame.
use crate::{
    completion::{
        context::{Context, Target},
        relation,
    },
    dialect,
    metadata::{Demand, Retry},
    relations,
};
use database::{Catalog, Column, DbObject, Engine, ObjectKind as Kind};
use egui::{
    CursorIcon, Event, Modifiers, PointerButton, Rect, Stroke, TextBuffer, Ui, pos2,
    text::{CCursorRange, CharIndex},
    text_edit::TextEditOutput,
};
#[cfg(test)]
use std::ops::Range;

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub enum ObjectLink<'a> {
    Schema(&'a str),
    Object(&'a str, &'a DbObject),
    Column(&'a str, &'a DbObject, &'a Column),
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

// Never fall back from an explicit owner or pick the first overload by catalog order.
fn find<'a>(
    catalog: &'a Catalog,
    owner: Option<&str>,
    name: &str,
    accepts: impl Fn(&DbObject) -> bool,
) -> Option<(&'a str, &'a DbObject)> {
    let default = match (catalog.engine, catalog.default_schema.as_str()) {
        (Engine::PostgreSql, "") => "public",
        (_, schema) => schema,
    };
    let in_schema = |s: &'a database::Schema| {
        s.objects
            .iter()
            .map(move |obj| (s.name.as_str(), obj))
            .filter(|(_, o)| o.routine_name.as_deref().unwrap_or(&o.name) == name && accepts(o))
    };
    let mut preferred = catalog
        .schemas
        .iter()
        .filter(|s| s.name == owner.unwrap_or(default))
        .flat_map(in_schema);
    if let Some(first) = preferred.next() {
        return preferred.next().is_none().then_some(first);
    }
    if owner.is_some() {
        return None;
    }
    unique(
        catalog
            .schemas
            .iter()
            .filter(|s| {
                s.name != default && (catalog.engine == Engine::PostgreSql || s.name == "PUBLIC")
            })
            .flat_map(in_schema),
    )
}

fn resolve<'a>(catalog: &'a Catalog, ctx: &Context<'_>, raw: &str) -> Option<ObjectLink<'a>> {
    let engine = catalog.engine;
    let name = relations::name(engine, raw);
    let qualifier = ctx.qualifier.as_deref();
    let previous = ctx.previous.to_ascii_uppercase();
    let source = matches!(ctx.target, Target::Relation | Target::AliasedRelation);
    let lookup = |schema: Option<&str>, table: &str| {
        if schema.is_none() && ctx.ctes.iter().any(|cte| cte == table) {
            return None;
        }
        find(catalog, schema, table, relation)
    };
    if ctx.target == Target::Alias || previous == "AS" {
        return None;
    }
    if ctx.next == "." || previous == "SCHEMA" {
        if !source && ctx.next == "." {
            if let Some(s) = ctx.sources.iter().find(|s| {
                s.qualifier() == name
                    && qualifier.is_none_or(|q| s.schema.as_deref() == Some(q) && s.alias.is_none())
            }) {
                let (schema, table) = lookup(s.schema.as_deref(), &s.name)?;
                return Some(ObjectLink::Object(schema, table));
            }
            if engine == Engine::Oracle
                && let Some((schema, obj)) = find(catalog, qualifier, &name, |o| {
                    matches!(o.kind, Kind::Package | Kind::Sequence)
                })
            {
                return Some(ObjectLink::Object(schema, obj));
            }
        }
        let schema = catalog
            .schemas
            .iter()
            .find(|s| s.name == name && qualifier.is_none())?;
        return Some(ObjectLink::Schema(&schema.name));
    }
    if qualifier.is_none() && dialect::keyword(engine, raw) && !source {
        return None;
    }
    let kind = match previous.as_str() {
        "CALL" | "PROCEDURE" => Some(Kind::Procedure),
        "FUNCTION" => Some(Kind::Function),
        "AGGREGATE" => Some(Kind::Aggregate),
        "INDEX" => Some(Kind::Index),
        "SEQUENCE" => Some(Kind::Sequence),
        "TYPE" | "DOMAIN" | "::" => Some(Kind::DataType),
        "PACKAGE" => Some(Kind::Package),
        "TRIGGER" => Some(Kind::Trigger),
        "SYNONYM" => Some(Kind::Synonym),
        _ => None,
    };
    if ctx.owner.is_some() && (source || kind.is_some() || ctx.next == "(") {
        return None;
    }
    let (schema, object) = if let Some(kind) = kind {
        find(catalog, qualifier, &name, |o| o.kind == kind)?
    } else if ctx.next == "("
        && !matches!(
            previous.as_str(),
            "INTO" | "TABLE" | "REFERENCES" | "EXISTS"
        )
    {
        find(catalog, qualifier, &name, |o| {
            matches!(o.kind, Kind::Function | Kind::Aggregate)
                || (engine == Engine::Oracle && o.kind == Kind::Procedure)
        })?
    } else if source || previous == "UPDATE" || (previous.is_empty() && ctx.next == ";") {
        lookup(qualifier, &name)?
    } else {
        // Resolve columns only through the sources of the current SELECT.
        return unique(ctx.sources.iter().filter_map(|s| {
            if qualifier.is_some_and(|q| q != s.qualifier())
                || ctx
                    .owner
                    .as_ref()
                    .is_some_and(|owner| Some(owner) != s.schema.as_ref() || s.alias.is_some())
            {
                return None;
            }
            let (schema, table) = lookup(s.schema.as_deref(), &s.name)?;
            let column = table.columns.iter().find(|col| col.name == name)?;
            Some(ObjectLink::Column(schema, table, column))
        }));
    };
    Some(ObjectLink::Object(schema, object))
}

fn link_context<'t>(catalog: &Catalog, text: &'t str, byte: usize) -> Option<Context<'t>> {
    // Completion expects a caret. Place it just after the actual glyph so the
    // first and last letters are both clickable, without including adjacent space.
    let cursor = byte + text[byte..].chars().next()?.len_utf8();
    let ctx = Context::parse(catalog.engine, text, cursor)?;
    let raw = &text[ctx.replace.clone()];
    if !ctx.replace.contains(&byte) || (raw.starts_with('"') && !raw.ends_with('"')) {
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
    let link = resolve(catalog, &ctx, &text[ctx.replace.clone()])?;
    Some((ctx.replace, link))
}

pub(super) fn follow<'a>(
    catalog: &'a Catalog,
    text: &str,
    byte: usize,
    demand: &mut Demand,
) -> Option<ObjectLink<'a>> {
    let ctx = link_context(catalog, text, byte)?;
    if demand.request(catalog, &ctx, Retry::Follow(byte)) {
        return None;
    }
    resolve(catalog, &ctx, &text[ctx.replace.clone()])
}

pub(super) fn interact<'a>(
    ui: &Ui,
    out: &mut TextEditOutput,
    clip: Rect,
    previous: CCursorRange,
    catalog: &'a Catalog,
    demand: &mut Demand,
) -> Option<ObjectLink<'a>> {
    if out.response.changed() || out.response.dragged() {
        return None;
    }
    let clicked = out.response.clicked_by(PointerButton::Primary);
    let pressed =
        out.response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
    let link_modifier = |m: Modifiers| (m.ctrl || m.command) && !m.alt && !m.shift;
    let pos = if clicked || pressed {
        // Later events in this frame can move the pointer or release Ctrl.
        let is_press = !clicked;
        let (pos, modifiers) = ui.input(|i| {
            i.events.iter().rev().find_map(|event| match *event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: down,
                    modifiers,
                } if down == is_press => Some((pos, modifiers)),
                _ => None,
            })
        })?;
        if !link_modifier(modifiers) {
            return None;
        }
        ui.ctx()
            .layer_transform_from_global(out.response.layer_id)
            .map_or(pos, |transform| transform * pos)
    } else {
        if !ui.input(|i| link_modifier(i.modifiers)) {
            return None;
        }
        out.response.hover_pos()?
    };
    let clip = clip.intersect(out.text_clip_rect);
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
    let col = row
        .glyphs
        .partition_point(|g| g.pos.x <= local.x - row.pos.x)
        .checked_sub(1)?;
    let offset: usize = rows[..index]
        .iter()
        .map(|r| r.char_count_including_newline().0)
        .sum();
    let text = out.galley.text();
    let byte = text.byte_index_from_char_index(CharIndex(offset + col)).0;
    let ctx = link_context(catalog, text, byte)?;
    let range = &ctx.replace;
    let pending = if clicked {
        demand.request(catalog, &ctx, Retry::Follow(byte))
    } else {
        Demand::default().request(catalog, &ctx, Retry::Follow(byte))
    };
    let link = if pending {
        None
    } else {
        Some(resolve(catalog, &ctx, &text[range.clone()])?)
    };
    let start = col.saturating_sub(text[range.start..byte].chars().count());
    let end = col + text[byte..range.end].chars().count();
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
    if clicked || pressed {
        out.state.cursor.set_char_range(Some(previous));
        out.state.clone().store(ui.ctx(), out.response.id);
    }
    clicked.then_some(link).flatten()
}
