use crate::{desktop::short, model::*};
use egui::{
    Align, Align2, Color32, DragAndDrop, FontId, Frame, Layout, Panel, PointerButton, Rect,
    RichText, ScrollArea, Sense, Ui, pos2, vec2,
};
use shortcuts::{Action, bindings};
use theme::{Icon, bold};
use ui::{Kind, action, bar, glyph, palette, tool};

const RESULTS_FOOTER_HEIGHT: f32 = 32.;

struct DraggedTab(Id);

/// Preview the new editor on press. Starting a drag restores the selection,
/// and only a confirmed click can initiate a database connection.
pub(crate) struct TabPress {
    target: Id,
    previous: Option<Id>,
    profile: Option<Id>,
}

enum TabMenuAction {
    TogglePin(Id),
    Rename(Id, String),
}

pub(crate) fn paging_key(ui: &Ui, action: Action) -> bool {
    ui.is_enabled()
        && ui.memory(|m| m.top_modal_layer().is_none())
        && bindings(ui.ctx()).consume(ui.ctx(), action)
}

pub(crate) fn show_all_button(ui: &mut Ui) -> bool {
    let label = if ui.available_width() >= 128. {
        "Exibir todos"
    } else {
        ""
    };
    let id = ui.make_persistent_id("confirm-read-all");
    if action(ui, Icon::ChevronsDown, label, Kind::Plain)
        .on_hover_text(bindings(ui.ctx()).tooltip(
            Action::FetchAll,
            "Carregar em lotes, respeitando os limites de memória das grades.",
        ))
        .clicked()
        || paging_key(ui, Action::FetchAll)
    {
        ui.data_mut(|data| data.insert_temp(id, true));
    }
    if !ui.data(|data| data.get_temp::<bool>(id).unwrap_or_default()) {
        return false;
    }
    let mut read = false;
    let modal = ui::dialog_for_ui(ui, id, 430., |ui| {
        ui.label(RichText::new("Carregar todas as linhas?").font(bold(19.)));
        ui.label(format!(
            "Resultados grandes podem demorar. A leitura para ao atingir {} MiB nesta consulta ou {} MiB no conjunto das grades.",
            database::ReadBudget::query_limit() >> 20,
            database::ReadBudget::total_limit() >> 20,
        ));
        ui.label(bindings(ui.ctx()).tooltip(
            Action::Cancel,
            "Para gerar um arquivo, use Exportar CSV. A leitura pode ser cancelada",
        ));
        ui.separator();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            read = action(ui, Icon::ChevronsDown, "Carregar", Kind::Primary).clicked();
            if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                ui.close();
            }
        });
    });
    if modal.should_close() || read {
        ui.data_mut(|data| data.remove::<bool>(id));
    }
    read
}

// Equal slots prevent fragments of adjacent tabs when scrolling to the active query.
fn tab_width(available: f32, count: usize) -> (f32, bool) {
    let slots = ((available / 116.).floor() as usize).max(1);
    let visible = count.clamp(1, slots);
    ((available / visible as f32).min(210.), count > slots)
}

fn scroll_dragged_tabs(ui: &Ui, content: Rect, pointer: egui::Pos2) {
    let viewport = content.intersect(ui.clip_rect());
    if !viewport.contains(pointer) || !ui.input(|i| i.pointer.primary_down()) {
        return;
    }
    let edge = (viewport.width() * 0.2).min(28.);
    let delta = if pointer.x < viewport.left() + edge && content.left() < viewport.left() - 0.5 {
        12.
    } else if pointer.x > viewport.right() - edge && content.right() > viewport.right() + 0.5 {
        -12.
    } else {
        return;
    };
    ui.scroll_with_delta(vec2(delta, 0.));
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(16));
}

fn tab_tooltip(ui: &mut Ui, tab: &Tab, connection: Option<&Connection>) {
    let path = tab
        .object
        .as_ref()
        .map_or(tab.display_name(), |o| o.spec.path.as_str());
    let Some(c) = connection else {
        ui.label(format!("Sem conexão  ·  {path}"));
        return;
    };
    ui.label(format!(
        "{}  ·  {}  ·  {path}",
        c.profile.name,
        c.context_label()
    ));
    if c.connecting.is_some() {
        ui.label("Conectando…");
    } else if let Some(live) = &c.live
        && live.loading
    {
        ui.horizontal(|ui| {
            ui::busy(ui);
            ui.label("Carregando catálogo…");
        });
        if let Some(progress) = live.catalog_progress() {
            ui.weak(progress);
        }
    }
}

fn tab_icon(tab: &Tab) -> Icon {
    if tab.admin.is_some() {
        Icon::ChartColumn
    } else if tab.invalid_objects.is_some() {
        Icon::TriangleAlert
    } else if tab.debugger.is_some() {
        Icon::Bug
    } else if tab.sessions.is_some() {
        Icon::Activity
    } else if let Some(design) = &tab.design {
        design.icon()
    } else if let Some(object) = &tab.object {
        object.spec.icon
    } else if let Some(editor) = &tab.oracle_editor {
        editor
            .object
            .object_kind()
            .map_or(Icon::FileCode, |kind| explorer::group(kind).1)
    } else if tab.path.is_some() {
        Icon::FileCode
    } else if let Some(origin) = &tab.script_origin {
        origin.icon()
    } else {
        Icon::CodeXml
    }
}

fn tab_button(
    ui: &mut Ui,
    tab: &Tab,
    accent: Option<u32>,
    active: bool,
    height: f32,
    limit: f32,
    fixed: bool,
) -> (Rect, egui::Response, egui::Response) {
    let p = theme::Palette::for_profile(ui.visuals().dark_mode, accent);
    let color = if active { p.text } else { p.muted };
    let mut job =
        egui::text::LayoutJob::simple_singleline(tab.display_name().to_owned(), bold(13.), color);
    let pin_space = if tab.pinned { 14. } else { 0. };
    let padding = 62. + pin_space;
    job.wrap = egui::text::TextWrapping::truncate_at_width((limit - padding).max(1.));
    let title = ui.painter().layout_job(job);
    let w = if fixed {
        limit
    } else {
        (title.size().x.ceil() + padding).min(limit)
    };
    let (_, rect) = ui.allocate_space(vec2(w, height));
    let close_at = rect.right_center() - vec2(14., 0.);
    let close_rect = Rect::from_center_size(close_at, vec2(22., height)).intersect(rect);
    let resp = ui.interact(
        rect.with_max_x(close_rect.left()),
        ui.make_persistent_id(("tab", tab.id)),
        Sense::click_and_drag(),
    );
    let close = ui.interact(
        close_rect,
        ui.make_persistent_id(("close", tab.id)),
        Sense::click(),
    );
    let close_hovered = close.hovered();
    if active {
        ui.painter().rect_filled(rect, 0, p.surface);
    } else if resp.hovered() || close_hovered || resp.dragged_by(PointerButton::Primary) {
        ui.painter().rect_filled(rect, 0, p.hover);
    }
    if active {
        let inner = rect.shrink(0.5);
        ui.painter().add(egui::Shape::line(
            vec![
                egui::pos2(inner.left(), rect.bottom()),
                inner.left_top(),
                inner.right_top(),
                egui::pos2(inner.right(), rect.bottom()),
            ],
            egui::Stroke::new(1., p.accent),
        ));
    }
    let at = rect.left_center();
    glyph(
        ui,
        at + vec2(15., 0.),
        tab_icon(tab),
        17.,
        if active || accent.is_some() {
            p.accent
        } else {
            p.muted
        },
    );
    if tab.pinned {
        glyph(ui, at + vec2(35., 0.), Icon::Pin, 12., p.accent);
    }
    ui.painter().galley(
        at + vec2(29. + pin_space, -title.size().y * 0.5),
        title,
        color,
    );
    let show_changes = if tab.sql_tab() {
        tab.grid.dirty()
    } else {
        tab.dirty()
    };
    if tab.running()
        || tab.recompiling_oracle_object()
        || (!close_hovered && (show_changes || tab.debug_active()))
    {
        ui.painter().circle_filled(
            close_at,
            3.5,
            if tab.running() || tab.recompiling_oracle_object() || tab.debug_active() {
                p.accent
            } else {
                p.muted
            },
        );
    } else {
        glyph(
            ui,
            close_at,
            Icon::X,
            14.,
            if close_hovered { p.text } else { p.muted },
        );
    }
    ui::rule(
        ui,
        rect.right_top() + vec2(0., 11.),
        rect.right_bottom() - vec2(0., 11.),
    );
    (
        rect,
        resp,
        close.on_hover_text(bindings(ui.ctx()).tooltip(Action::CloseTab, "Fechar aba")),
    )
}

impl App {
    fn tab_target(&self, widget: egui::Id) -> Option<(Id, crate::ui_diagnostics::TabSource)> {
        let &(_, id, source) = self.tab_targets.iter().find(|(w, ..)| *w == widget)?;
        self.tabs
            .iter()
            .any(|tab| tab.id == id)
            .then_some((id, source))
    }

    fn preview_tab(&mut self, ctx: &egui::Context) -> Option<Id> {
        if self.dialog.is_some()
            || !ctx.input(|i| i.pointer.primary_pressed() && i.pointer.primary_down())
        {
            return None;
        }
        let widget = ctx.viewport(|v| v.hits.click.map(|hit| hit.id))?;
        let (id, crate::ui_diagnostics::TabSource::Bar) = self.tab_target(widget)? else {
            return None;
        };
        if self.active == Some(id) || !ctx.read_response(widget)?.is_pointer_button_down_on() {
            return None;
        }
        self.tab_press = Some(TabPress {
            target: id,
            previous: self.active,
            profile: self.selected,
        });
        self.focus_tab(Some(id));
        // Keep a partially visible tab under the mouse until release.
        self.reveal_tab = false;
        crate::ui_diagnostics::tab_pressed();
        Some(id)
    }

    /// Use egui's hit test before drawing the contextual controls. The X and
    /// the tab body are distinct widgets, even when the title is truncated.
    pub(crate) fn apply_tab_click(&mut self, ctx: &egui::Context) -> Option<Id> {
        let clicked = ctx
            .interaction_snapshot(|hit| hit.clicked)
            .and_then(|widget| {
                let target = self.tab_target(widget)?;
                ctx.read_response(widget)?.clicked().then_some(target)
            });
        if self.tab_press.is_some() {
            let finished = ctx.input(|i| {
                !i.pointer.primary_down()
                    || i.pointer.is_decidedly_dragging()
                    || i.events.contains(&egui::Event::WindowFocused(false))
            });
            if !finished {
                return None;
            }
            let press = self.tab_press.take()?;
            if self.active == Some(press.target)
                && clicked.is_none_or(|(id, _)| id != press.target)
                && press
                    .previous
                    .is_none_or(|id| self.tabs.iter().any(|t| t.id == id))
            {
                self.focus_tab(press.previous);
                self.selected = press.profile;
                self.reveal_tab = false;
            }
        }
        // A click outside TextEdit can clear its focus on release. Commit
        // through activate() even when the press already showed this editor.
        if let Some((id, source)) = clicked {
            self.select_tab_from_input(id, source);
            return Some(id);
        }
        self.preview_tab(ctx)
    }

    fn select_tab_from_input(&mut self, id: Id, source: crate::ui_diagnostics::TabSource) {
        let previous = self.active;
        self.activate(Some(id));
        if self.active != previous {
            crate::ui_diagnostics::tab_selected(source);
        }
    }

    pub fn tabstrip(&mut self, ui: &mut Ui, early: Option<Id>) -> Option<Rect> {
        let p = palette(ui);
        let mut activate = None;
        let mut close = None;
        let mut menu_action = None;
        let mut add = false;
        let mut visible_active = None;
        let mut reorder = None;
        let dragged = DragAndDrop::payload::<DraggedTab>(ui.ctx());
        let pointer = dragged
            .as_ref()
            .and_then(|_| ui.input(|i| i.pointer.interact_pos()));
        let mut insertion = None;
        // The open-tabs menu is placed first on the right. Lay out the tabs
        // from left to right in the remaining space.
        bar(ui, ui.available_height(), 0., p.bg, |ui| {
            let height = ui.available_height();
            ui.spacing_mut().item_spacing.x = 0.;
            let width = (ui.available_width() - 32.).max(1.);
            let (limit, overflow) = tab_width(width, self.tabs.len());
            let width_id = ui.make_persistent_id("tab-strip-width");
            let resized = ui.data_mut(|data| {
                let previous = data.get_temp::<f32>(width_id);
                data.insert_temp(width_id, width);
                previous != Some(width)
            });
            let reveal = std::mem::take(&mut self.reveal_tab) || resized;
            let scroll = ScrollArea::horizontal()
                .id_salt("tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([true, false])
                .max_width(width)
                .animated(false)
                .show(ui, |ui| {
                    ui.set_height(height);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        let mut visible = 0..self.tabs.len();
                        if overflow {
                            let origin = ui.next_widget_position();
                            let clip = ui.clip_rect();
                            let count = self.tabs.len();
                            visible.start =
                                (((clip.left() - origin.x) / limit).floor() as usize).min(count);
                            visible.end = (((clip.right() - origin.x) / limit).ceil() as usize)
                                .min(count)
                                .max(visible.start);
                            if let Some(pos) = pointer {
                                let content =
                                    Rect::from_min_size(origin, vec2(count as f32 * limit, height));
                                scroll_dragged_tabs(ui, content, pos);
                            }
                            if dragged.is_none()
                                && reveal
                                && let Some(i) =
                                    self.tabs.iter().position(|t| Some(t.id) == self.active)
                            {
                                ui.scroll_to_rect(
                                    Rect::from_min_size(
                                        origin + vec2(i as f32 * limit, 0.),
                                        vec2(limit, height),
                                    ),
                                    None,
                                );
                            }
                            ui.add_space(visible.start as f32 * limit);
                        }
                        for index in visible.clone() {
                            let tab = &self.tabs[index];
                            let active = Some(tab.id) == self.active;
                            let accent = self.profile_accent(tab.connection);
                            let (rect, resp, close_button) =
                                tab_button(ui, tab, accent, active, height, limit, overflow);
                            if resp.hovered() || close_button.hovered() {
                                let hit = if close_button.hovered() {
                                    &close_button
                                } else {
                                    &resp
                                };
                                self.pointer.set_region(
                                    hit.interact_rect.shrink(0.5),
                                    ui.pixels_per_point(),
                                );
                            }
                            if resp.drag_started_by(PointerButton::Primary) {
                                resp.dnd_set_drag_payload(DraggedTab(tab.id));
                                ui.ctx().request_repaint();
                            }
                            if let Some(pos) = pointer {
                                if pos.x >= rect.center().x {
                                    insertion = Some((index + 1, rect.right()));
                                } else if insertion.is_none() {
                                    insertion = Some((index, rect.left()));
                                }
                            }
                            if active {
                                let visible = rect.intersect(ui.clip_rect());
                                if visible.is_positive() {
                                    visible_active = Some(visible);
                                }
                            }
                            self.tab_targets.push((
                                resp.id,
                                tab.id,
                                crate::ui_diagnostics::TabSource::Bar,
                            ));
                            if active && dragged.is_none() && reveal && !overflow {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() {
                                activate = Some(tab.id);
                            }
                            if close_button.clicked()
                                || close_button.middle_clicked()
                                || resp.middle_clicked()
                            {
                                close = Some(tab.id);
                            }
                            resp.union(close_button).context_menu(|ui| {
                                theme::color_profile(ui, accent);
                                let (icon, label) = if tab.pinned {
                                    (Icon::PinOff, "Desafixar aba")
                                } else {
                                    (Icon::Pin, "Fixar aba")
                                };
                                if ui
                                    .add(
                                        egui::Button::new((
                                            theme::icon(icon, 14., palette(ui).muted),
                                            label,
                                        ))
                                        .shortcut_text(bindings(ui.ctx()).hint(Action::PinTab)),
                                    )
                                    .clicked()
                                {
                                    menu_action = Some(TabMenuAction::TogglePin(tab.id));
                                    ui.close();
                                }
                                if ui
                                    .add(
                                        egui::Button::new((
                                            theme::icon(Icon::Pencil, 14., palette(ui).muted),
                                            "Renomear aba",
                                        ))
                                        .shortcut_text(bindings(ui.ctx()).hint(Action::RenameTab)),
                                    )
                                    .clicked()
                                {
                                    menu_action = Some(TabMenuAction::Rename(
                                        tab.id,
                                        tab.display_name().to_owned(),
                                    ));
                                    ui.close();
                                }
                            });
                            resp.on_hover_ui(|ui| {
                                tab_tooltip(ui, tab, self.connection(tab.connection))
                            });
                        }
                        if overflow {
                            ui.add_space((self.tabs.len() - visible.end) as f32 * limit);
                        }
                    });
                });
            if let (Some(dragged), Some(pos), Some((slot, x))) = (&dragged, pointer, insertion)
                && scroll.inner_rect.contains(pos)
                && let Some(from) = self.tabs.iter().position(|tab| tab.id == dragged.0)
                && slot != from
                && slot != from + 1
                && {
                    let boundary = self.tabs.partition_point(|tab| tab.pinned);
                    if self.tabs[from].pinned {
                        slot <= boundary
                    } else {
                        slot >= boundary
                    }
                }
            {
                let rect = scroll.inner_rect;
                let x = x.clamp(rect.left(), rect.right());
                let p = theme::Palette::for_profile(
                    ui.visuals().dark_mode,
                    self.profile_accent(self.tabs[from].connection),
                );
                ui.painter_at(rect).line_segment(
                    [pos2(x, rect.top() + 3.), pos2(x, rect.bottom() - 3.)],
                    egui::Stroke::new(2., p.accent),
                );
                if ui.input(|i| i.pointer.button_released(PointerButton::Primary)) {
                    DragAndDrop::clear_payload(ui.ctx());
                    reorder = Some((from, if slot > from { slot - 1 } else { slot }));
                }
            }
            add = tool(
                ui,
                Icon::Plus,
                &bindings(ui.ctx()).tooltip(Action::NewQuery, "Nova consulta"),
            );
        });
        if let Some((from, to)) = reorder {
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
            self.schedule_workspace();
            ui.ctx().request_repaint();
        }
        if let Some(id) = activate.filter(|&id| Some(id) != early) {
            self.select_tab_from_input(id, crate::ui_diagnostics::TabSource::Bar);
        }
        if let Some(id) = close {
            self.close_tab(id, false);
        }
        match menu_action {
            Some(TabMenuAction::TogglePin(id)) => self.toggle_tab_pin(id),
            Some(TabMenuAction::Rename(id, name)) => {
                self.dialog = Some(Dialog::RenameTab {
                    id,
                    name,
                    focus: true,
                });
            }
            None => {}
        }
        if add {
            self.new_tab(None, String::new(), self.selected);
        }
        visible_active
    }

    pub(crate) fn open_tabs_menu(&mut self, ui: &mut Ui, early: Option<Id>) {
        let p = palette(ui);
        let mut activate = None;
        ui.menu_button(theme::icon(Icon::ChevronDown, 15., p.muted), |ui| {
            ui.set_style(ui.ctx().global_style());
            ui.set_width(290.);
            let row_height = ui.spacing().interact_size.y;
            ScrollArea::vertical()
                .id_salt("entries")
                .max_height(310.)
                .show_rows(ui, row_height, self.tabs.len(), |ui, rows| {
                    for tab in &self.tabs[rows] {
                        let connection = self.connection(tab.connection);
                        let name = connection.map_or("Sem conexão", |c| &c.profile.name);
                        let entry =
                            format!("{}  ·  {}", short(tab.display_name(), 24), short(name, 20));
                        let accent = connection.and_then(|c| c.profile.accent);
                        let p = theme::Palette::for_profile(ui.visuals().dark_mode, accent);
                        let color = if accent.is_some() { p.accent } else { p.text };
                        let response = ui
                            .selectable_label(
                                self.active == Some(tab.id),
                                RichText::new(entry).color(color),
                            )
                            .on_hover_ui(|ui| tab_tooltip(ui, tab, connection));
                        self.tab_targets.push((
                            response.id,
                            tab.id,
                            crate::ui_diagnostics::TabSource::Menu,
                        ));
                        if response.clicked() {
                            activate = Some(tab.id);
                            ui.close();
                        }
                    }
                });
        })
        .response
        .on_hover_text(bindings(ui.ctx()).tooltip(Action::NextTab, "Abas abertas"));
        if let Some(id) = activate.filter(|&id| Some(id) != early) {
            self.select_tab_from_input(id, crate::ui_diagnostics::TabSource::Menu);
        }
    }

    pub(crate) fn tab_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::RenameTab { id, name, focus }) = &mut self.dialog else {
            return;
        };
        let mut accept = false;
        let modal = ui::dialog(ctx, egui::Id::unique(("rename-tab", *id)), 400., |ui| {
            ui.label(RichText::new("Renomear aba").font(bold(20.)));
            let input_id = ui.make_persistent_id("tab-name");
            let mut edit = ui::dialog_text_field(ui, input_id, name, "Nome da aba", *focus);
            if std::mem::take(focus) {
                edit.response.request_focus();
                edit.state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(name.chars().count()),
                    )));
                edit.state.store(ui.ctx(), edit.response.id);
            }
            let valid = !name.trim().is_empty();
            accept = valid
                && edit.response.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                accept |= ui
                    .add_enabled_ui(valid, |ui| {
                        action(ui, Icon::Check, "Renomear", Kind::Primary).clicked()
                    })
                    .inner;
                if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                    ui.close();
                }
            });
        });
        if accept {
            if let Some(Dialog::RenameTab { id, name, .. }) = self.dialog.take() {
                self.rename_tab(id, &name);
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }

    pub fn workspace(&mut self, ui: &mut Ui) {
        if self.tab().is_some_and(|tab| tab.admin.is_some()) {
            self.admin_workspace(ui);
            return;
        }
        if self.tab().is_some_and(|tab| tab.invalid_objects.is_some()) {
            self.invalid_objects_workspace(ui);
            return;
        }
        if let Some(tab) = self.tab_mut()
            && let Some(debugger) = &mut tab.debugger
        {
            ui.push_id(("debugger", tab.id), |ui| debugger.show(ui));
            return;
        }
        if self.tab().is_some_and(|tab| tab.sessions.is_some()) {
            self.sessions_workspace(ui);
            return;
        }
        // A cancellation request is not a terminal result. Keep displaying
        // the worker's phase until the server confirms the actual outcome.
        if let Some(tab) = self.tab()
            && let Some(live) = self
                .connection(tab.connection)
                .and_then(|c| c.live.as_ref())
            && (live.running == Some(tab.id) || live.designing == Some(tab.id))
            && let Some(status) = live.session.operation_status()
        {
            let can_stop = tab.saving == Some(Saving::Sent) && status.can_cancel;
            bar(ui, 32., 7., palette(ui).subtle, |ui| {
                if can_stop
                    && action(ui, Icon::Square, "Cancelar", Kind::Danger)
                        .on_hover_text(bindings(ui.ctx()).tooltip(Action::Cancel, "Cancelar"))
                        .clicked()
                {
                    self.cancel();
                }
                ui.add(egui::Label::new(&status.message).truncate())
                    .on_hover_text(&status.message);
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.tab().is_some_and(|tab| tab.design.is_some()) {
            self.design_workspace(ui);
            return;
        }
        if self.tab().is_some_and(|tab| tab.object.is_some()) {
            let tab = self.tab_mut().unwrap();
            if let Some((title, log)) = &tab.maintenance_log {
                let mut close = false;
                Panel::bottom("maintenance-messages")
                    .default_size(180.)
                    .size_range(75.0..=(ui.available_height() * 0.65).max(75.))
                    .resizable(true)
                    .show(ui, |ui| {
                        bar(ui, 32., 8., palette(ui).subtle, |ui| {
                            ui.label(
                                RichText::new(format!("{title}  ·  Mensagens")).font(bold(13.)),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                close = tool(ui, Icon::X, "Fechar mensagens");
                                if tool(ui, Icon::Copy, "Copiar mensagens") {
                                    ui.ctx().copy_text(log.clone());
                                }
                            });
                        });
                        show_notices(ui, tab.id, log, f32::INFINITY);
                    });
                if close {
                    tab.maintenance_log = None;
                }
            }
            self.object_workspace(ui);
            return;
        }
        if self.tab().is_some_and(|tab| tab.oracle_editor.is_some()) {
            self.oracle_object_toolbar(ui);
        }
        let p = palette(ui);
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| Some(t.id) == self.active)
            .unwrap();
        let profile = self
            .connections
            .iter()
            .find(|c| Some(c.id) == tab.connection);
        let (engine, legacy) = profile
            .map(|c| (c.profile.engine, c.profile.oracle_legacy))
            .unwrap_or_default();
        if self.dialog.is_none() {
            tab.find_in_editor(ui);
        }
        let h = ui.available_height();
        let mut gutter_width = 0.0;
        if tab.oracle_editor.is_none() {
            let destination = profile.map_or_else(String::new, |c| c.write_label());
            let collapsed = tab.collapsed;
            let panel = Panel::bottom(if collapsed {
                "results-collapsed"
            } else {
                "results"
            })
            .frame(Frame::NONE.fill(p.surface))
            .show_separator_line(true);
            let panel = if collapsed {
                panel.exact_size(RESULTS_FOOTER_HEIGHT).resizable(false)
            } else {
                panel
                    .resizable(true)
                    .default_size(
                        self.layout
                            .results_height
                            .unwrap_or_else(|| (h * 0.46).max(130.)),
                    )
                    .size_range(105.0..=(h - 86.).max(110.))
            };
            let results = panel.show(ui, |ui| {
                let content = ui.max_rect();
                ui.set_min_height(ui.available_height());
                let grid_gutter = ui
                    .push_id(tab.id, |ui| {
                        tab.results(
                            ui,
                            &destination,
                            engine == database::Engine::Oracle && !legacy,
                            profile.is_some_and(|c| c.profile.read_only),
                        )
                    })
                    .inner;
                (content, grid_gutter)
            });
            if !collapsed {
                self.layout.results_height = Some(results.response.rect.height());
                if let (content, Some(width)) = results.inner {
                    // Continue the divider through the space reserved for the resize handle.
                    gutter_width = width;
                    let x = content.left() + width.min(content.width());
                    ui.painter().vline(
                        x,
                        results.response.rect.top()..=content.top(),
                        (1., p.line),
                    );
                }
            }
        }
        self.script_workspace_with_gutter(ui, gutter_width);
    }

    pub(crate) fn script_workspace(&mut self, ui: &mut Ui) {
        self.script_workspace_with_gutter(ui, 0.0);
    }

    fn script_workspace_with_gutter(&mut self, ui: &mut Ui, gutter_width: f32) {
        use crate::ui_diagnostics::{self, Stage};

        let tab = self
            .tabs
            .iter_mut()
            .find(|t| Some(t.id) == self.active)
            .unwrap();
        let profile = self
            .connections
            .iter()
            .find(|c| Some(c.id) == tab.connection);
        let (engine, legacy) = profile
            .map(|c| (c.profile.engine, c.profile.oracle_legacy))
            .unwrap_or_default();
        tab.editor.set_dialect(engine, legacy);
        tab.editor.auto_indent = self.auto_indent;
        tab.editor.auto_pairs = self.auto_pairs;
        let live = profile.and_then(|c| c.live.as_ref());
        tab.editor.connecting = profile.is_some_and(|c| c.connecting.is_some());
        tab.editor.catalog_failed = live.is_some_and(Live::catalog_failed);
        let catalog = live.map(|live| &live.catalog);
        let editor_enabled = self.dialog.is_none() && !(tab.object_script_page() && tab.running());
        if editor_enabled && tab.object_script_page() {
            tab.find_in_editor(ui);
        }

        let revision = ui_diagnostics::enabled().then(|| {
            ui_diagnostics::cache_hit(tab.editor.view_cache_ready());
            let _prepare = ui_diagnostics::measure(Stage::PrepareEditor);
            tab.editor.prepare_view(ui.ctx(), catalog);
            tab.editor.text.revision()
        });
        let link = ui
            .add_enabled_ui(editor_enabled, |ui| {
                let mut timing = ui_diagnostics::measure(Stage::Editor);
                timing.work(1, tab.editor.text.len());
                tab.editor.show_with_gutter(ui, catalog, gutter_width)
            })
            .inner;
        if let Some(message) = tab.editor.take_indent_feedback() {
            self.confirmation = Some((message.into(), std::time::Instant::now()));
            ui.ctx().request_repaint();
        }
        if revision.is_some_and(|old| !old.ptr_eq(&tab.editor.text.revision())) {
            ui_diagnostics::editor_changed();
        }
        if let Some(link) = link
            && let (Some(profile), Some(catalog)) = (profile, catalog)
        {
            use explorer::Target;
            use sql_editor::ObjectLink;
            let target = match link {
                ObjectLink::Schema(schema) => Target::Schema(schema),
                ObjectLink::Object(schema, obj) => Target::Object(schema, obj),
                ObjectLink::Column(schema, obj, col) => Target::Column(schema, obj, col),
            };
            if let Some(action) = target.open(catalog) {
                self.object_action(ui.ctx(), profile.id, action);
            }
        } else if let Some(request) = tab.editor.take_catalog_request()
            && let Some(id) = tab.connection
        {
            self.editor_metadata(id, request);
        }
    }
}

impl Tab {
    // Give the focused editor the shortcut before the results grid handles it.
    fn find_in_editor(&mut self, ui: &Ui) {
        if self.editor.has_focus(ui.ctx()) && bindings(ui.ctx()).consume(ui.ctx(), Action::Find) {
            self.editor.open_search();
        }
    }

    fn results(
        &mut self,
        ui: &mut Ui,
        destination: &str,
        native_oracle: bool,
        read_only: bool,
    ) -> Option<f32> {
        let p = palette(ui);
        let progress = self.query_progress.as_deref();
        let verifying_columns = matches!(self.output, Output::Running(_))
            && progress.is_some_and(|p| p.preview().is_some());
        let summary = |ui: &mut Ui, rows: Option<usize>, more: bool, elapsed| {
            let time = progress.and_then(|p| p.elapsed()).unwrap_or(elapsed);
            let label = ui.label(
                RichText::new(format!("IDE {}", milliseconds(time)))
                    .size(12.5)
                    .color(p.muted),
            );
            if let Some(progress) = progress {
                label.on_hover_ui(|ui| {
                    ui.label(progress.details(elapsed));
                });
            }
            if let Some(rows) = rows
                && ui.available_width() >= 52.
            {
                ui::spacer(ui);
                let suffix = if more && ui.available_width() > 105. {
                    " linhas carregadas"
                } else {
                    " linhas"
                };
                ui.label(
                    RichText::new(format!("{rows}{suffix}"))
                        .size(12.5)
                        .color(p.muted),
                );
            }
        };
        let grid_footer_visible = !self.collapsed
            && matches!(&self.output, Output::Finished(result)
                if result.pending_lobs.is_none() && result.sets.get(self.set).is_some());
        let was_collapsed = self.collapsed;
        if !grid_footer_visible {
            Panel::bottom(ui.scope_id().with("results-footer"))
                .exact_size(RESULTS_FOOTER_HEIGHT)
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::NONE)
                .show(ui, |ui| {
                    bar(ui, RESULTS_FOOTER_HEIGHT, 6., p.bg, |ui| {
                        let result = match &self.output {
                            Output::Finished(result) => Some(result),
                            _ => None,
                        };
                        let before = self.set;
                        result_options(
                            ui,
                            native_oracle,
                            &mut self.defer_lobs,
                            result.map_or(0, |result| result.sets.len()),
                            &mut self.set,
                        );
                        if before != self.set {
                            self.grid = Default::default();
                        }
                        if let Some(result) = result {
                            let notices = if was_collapsed || !result.sets.is_empty() {
                                &result.notices
                            } else {
                                ""
                            };
                            result_messages(ui, self.id, result.truncated, notices);
                            if !was_collapsed && let Some(handle) = &result.pending_lobs {
                                if matches!(self.fetch, Some(Fetch::Lobs | Fetch::LoadingLobs)) {
                                    ui::busy(ui);
                                    ui.label("Carregando LOBs…");
                                } else if handle.lease.is_closed() {
                                    ui.add(egui::Label::new("Prévia incompleta").truncate())
                                        .on_hover_text(
                                            "Execute a consulta novamente para carregar os LOBs.",
                                        );
                                } else if ui
                                    .add_enabled_ui(self.fetch.is_none(), |ui| {
                                        action(ui, Icon::ChevronsDown, "Carregar LOBs", Kind::Plain)
                                            .on_hover_text(
                                                "Carregue os valores para editar ou exportar.",
                                            )
                                            .clicked()
                                    })
                                    .inner
                                {
                                    self.lob_export=None;
                                    self.fetch = Some(Fetch::Lobs);
                                    ui.ctx().request_repaint();
                                }
                                if self.fetch.is_none() && !handle.lease.is_closed() &&
                                    self.grid.masked_count()==0 && !self.private_query &&
                                    let Some(set)=result.sets.get(self.set) &&
                                    let Some((row,column))=self.grid.selected_lob(set) &&
                                    ui.button("Salvar LOB…").on_hover_text("Salvar somente a célula selecionada em blocos, sem carregar os outros LOBs. BLOB em binário e texto em UTF-8.").clicked() &&
                                    let Some(path)=rfd::FileDialog::new().set_file_name(if set.rows[row][column].as_deref().is_some_and(|v|v.starts_with("[BLOB")){"valor.bin"}else{"valor.txt"}).save_file()
                                {
                                    self.lob_export=Some(database::LobExport{id:handle.id,row,column,path});
                                    self.fetch=Some(Fetch::Lobs);
                                    ui.ctx().request_repaint();
                                }
                            }
                        } else if !was_collapsed && verifying_columns {
                            ui.label(RichText::new("Verificando colunas…").color(p.muted));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if tool(
                                ui,
                                if was_collapsed {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                "Recolher ou expandir",
                            ) {
                                self.collapsed = !was_collapsed;
                                ui.ctx().request_repaint();
                            }
                            if let Some(result) = result {
                                summary(
                                    ui,
                                    result.sets.get(self.set).map(|set| set.rows.len()),
                                    result.cursor.is_some() || self.fetch.is_some(),
                                    result.elapsed,
                                );
                                if was_collapsed && self.fetch.is_some() {
                                    ui::busy(ui);
                                }
                            } else if !was_collapsed && verifying_columns {
                                summary(ui, None, false, std::time::Duration::ZERO);
                            }
                        });
                    });
                });
        }
        if was_collapsed || self.collapsed {
            return None;
        }
        let shared_gutter = |ui: &Ui, rows: usize| {
            self.editor
                .line_number_width(ui)
                .max(data_grid::required_row_number_width(ui, rows))
        };
        match &mut self.output {
            Output::Idle => placeholder(
                ui,
                Icon::SquareTerminal,
                "Nenhum resultado ainda",
                "Execute um comando com Ctrl + Enter",
                p.muted,
            ),
            Output::Waiting { .. } => placeholder(
                ui,
                Icon::Clock,
                "Preparando conexão",
                "Aguardando o banco para enviar a consulta",
                p.accent,
            ),
            Output::Running(start) => {
                if let Some(progress) = &mut self.query_progress
                    && let Some(set) = progress.preview()
                {
                    // No editing or cursor controls before the final result.
                    let width = shared_gutter(ui, set.rows.len());
                    self.grid.set_row_number_width(width);
                    ui.push_id(self.set, |ui| self.grid.show(ui, set));
                    progress.grid_drawn(ui);
                    return Some(width);
                }
                // A provider response wakes the window immediately. The
                // timer is only needed when the visible second changes.
                let elapsed = start.elapsed();
                let seconds = elapsed.as_secs();
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(seconds + 1) - elapsed);
                placeholder(
                    ui,
                    Icon::Clock,
                    "Consulta em execução",
                    &format!("{seconds} s"),
                    p.accent,
                );
            }
            Output::Error(err) => {
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .content_margin(12)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Erro na consulta")
                                .font(bold(16.))
                                .color(p.danger),
                        );
                        ui.add_space(8.);
                        ui.label(RichText::new(err.as_str()).monospace());
                    });
            }
            Output::Finished(result) => {
                let sets = result.sets.len();
                if sets == 0 {
                    if !result.notices.is_empty() {
                        show_notices(ui, self.id, &result.notices, f32::INFINITY);
                        return None;
                    }
                    let s = format!(
                        "{} linhas reportadas pelo servidor  ·  {} resultado(s)",
                        result.affected,
                        result.sets.len()
                    );
                    placeholder(ui, Icon::CircleCheck, "Execução concluída", &s, p.accent);
                } else if let Some(set) = result.sets.get_mut(self.set) {
                    let _grid = crate::ui_diagnostics::measure(crate::ui_diagnostics::Stage::Grid);
                    let width = shared_gutter(ui, set.rows.len());
                    self.grid.set_row_number_width(width);
                    let collapse = std::cell::Cell::new(false);
                    let show_all = std::cell::Cell::new(false);
                    let mut selected_set = self.set;
                    ui.push_id(self.set, |ui| {
                        if result.pending_lobs.is_some() {
                            self.grid.show(ui, set);
                        } else {
                            let rows = set.rows.len();
                            let more = result.cursor.is_some() || self.fetch.is_some();
                            let locked = read_only.then(|| Err(admin::READ_ONLY.into()));
                            self.grid.interactive(
                                ui,
                                set,
                                locked.as_ref().or(result.grid.as_ref()),
                                self.saving.is_some(),
                                destination,
                                Some(data_grid::GridFooter {
                                    leading: &mut |ui| {
                                        result_messages(
                                            ui,
                                            self.id,
                                            result.truncated,
                                            &result.notices,
                                        );
                                        result_options(
                                            ui,
                                            native_oracle,
                                            &mut self.defer_lobs,
                                            sets,
                                            &mut selected_set,
                                        );
                                    },
                                    summary: &|ui| summary(ui, Some(rows), more, result.elapsed),
                                    trailing: &|ui| {
                                        if tool(
                                            ui,
                                            Icon::ChevronDown,
                                            &bindings(ui.ctx()).tooltip(
                                                Action::ToggleResults,
                                                "Recolher resultados",
                                            ),
                                        ) {
                                            collapse.set(true);
                                        }
                                        if self.fetch.is_some() {
                                            ui::busy(ui);
                                        } else if result.cursor.is_some() {
                                            show_all.set(show_all_button(ui));
                                        }
                                    },
                                }),
                            );
                        }
                    });
                    if collapse.get() {
                        self.collapsed = true;
                    }
                    if let Some(progress) = &mut self.query_progress {
                        progress.grid_drawn(ui);
                    }
                    if selected_set != self.set {
                        self.set = selected_set;
                        self.grid = Default::default();
                        ui.ctx().request_repaint();
                        return Some(width);
                    }
                    let show_all = show_all.get();
                    if !self.collapsed
                        && (show_all || self.grid.near_end() || paging_key(ui, Action::FetchNext))
                        && (show_all || ui.ctx().memory(|m| m.top_modal_layer().is_none()))
                        && result.cursor.is_some()
                        && self.fetch.is_none()
                        && self.saving.is_none()
                    {
                        self.fetch = Some(if show_all { Fetch::All } else { Fetch::Next });
                        ui.ctx().request_repaint();
                    }
                    return Some(width);
                }
            }
        }
        None
    }
}

fn result_options(
    ui: &mut Ui,
    native_oracle: bool,
    defer_lobs: &mut bool,
    sets: usize,
    selected: &mut usize,
) {
    if native_oracle {
        let label = if ui.available_width() >= 680. {
            "LOBs sob demanda"
        } else {
            "LOBs"
        };
        ui.checkbox(defer_lobs, label)
            .on_hover_text("Na próxima consulta desta aba, adiar a leitura de CLOB, NCLOB e BLOB.");
    }
    if sets > 1 {
        egui::ComboBox::from_id_salt("result-set")
            .width(60.)
            .selected_text(format!("# {}", *selected + 1))
            .show_ui(ui, |ui| {
                for n in 0..sets {
                    ui.selectable_value(selected, n, format!("Resultado {}", n + 1));
                }
            });
    }
}

fn result_messages(ui: &mut Ui, id: Id, truncated: bool, notices: &str) {
    if !truncated && notices.is_empty() {
        return;
    }
    const PARTIAL: &str = "Resultado parcial. Confira as mensagens ou restrinja a consulta.";
    let p = palette(ui);
    ui::spacer(ui);
    let (icon, label, color) = if truncated {
        (Icon::TriangleAlert, "Resultado parcial", p.warning)
    } else {
        (Icon::MessageSquare, "Mensagens", p.muted)
    };
    let content = if ui.available_width() >= 310. {
        label
    } else {
        ""
    };
    ui.menu_button(
        (
            theme::icon(icon, 15., color),
            RichText::new(content).color(color),
        ),
        |ui| {
            ui.set_width(360.);
            if truncated {
                ui.colored_label(p.warning, PARTIAL);
            }
            if !notices.is_empty() {
                show_notices(ui, id, notices, 240.);
            }
        },
    )
    .response
    .on_hover_text(if truncated {
        PARTIAL
    } else {
        "Mensagens do servidor"
    });
}

fn show_notices(ui: &mut Ui, id: Id, log: &str, max_height: f32) {
    ScrollArea::vertical()
        .id_salt(("server-messages", id))
        .max_height(max_height)
        .auto_shrink([false, max_height.is_finite()])
        .content_margin(10)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(log).monospace())
                    .wrap()
                    .selectable(true),
            );
        });
}

fn placeholder(ui: &mut Ui, icon: Icon, title: &str, hint: &str, color: Color32) {
    let r = ui.available_rect_before_wrap();
    let at = r.center();
    if r.height() > 95. {
        glyph(ui, at - vec2(0., 28.), icon, 24., color);
    }
    ui.painter().text(
        at + vec2(0., 4.),
        Align2::CENTER_CENTER,
        title,
        bold(15.),
        palette(ui).text,
    );
    ui.painter().text(
        at + vec2(0., 26.),
        Align2::CENTER_CENTER,
        hint,
        FontId::proportional(13.),
        palette(ui).muted,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, CornerRadius, Event, RawInput, Shape, pos2};

    fn tab_frame(app: &mut App, width: f32, events: Vec<Event>) -> egui::FullOutput {
        let ctx = app.ctx.clone();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width, 32.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            app.tab_targets.clear();
            app.tabstrip(ui, None);
        })
    }

    fn tab_rect(app: &App, tab: Id) -> Rect {
        let (widget, ..) = app
            .tab_targets
            .iter()
            .find(|(_, id, _)| *id == tab)
            .unwrap();
        app.ctx.read_response(*widget).unwrap().rect
    }

    fn tab_pointer(pos: egui::Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn tab_tooltip_tracks_catalog_loading_only_for_its_connection() {
        let ctx = Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting =
            Some(crate::provider::Session::with_catalog(Default::default()));
        app.poll();
        app.new_tab(None, String::new(), Some(0));
        app.new_tab(None, String::new(), None);
        let shows_loading = |app: &App, index: usize| {
            let tab = &app.tabs[index];
            let output = ctx.run_ui(RawInput::default(), |ui| {
                tab_tooltip(ui, tab, app.connection(tab.connection));
            });
            let found = output.shapes.iter().any(|s| {
                matches!(&s.shape,
                Shape::Text(t) if t.galley.text() == "Carregando catálogo…")
            });
            output.drop_without_applying_deltas();
            found
        };
        app.connections[0].start_names_read_for_test(&ctx);
        assert!(shows_loading(&app, 0));
        assert!(!shows_loading(&app, 1));
        app.connections[0].live.as_mut().unwrap().loading = false;
        assert!(!shows_loading(&app, 0));
    }

    #[test]
    fn tab_context_menu_pins_and_renames_the_right_clicked_tab() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        app.new_tab(Some("Consulta A".into()), String::new(), None);
        let active = app.active;
        app.push_tab("Consulta B".into(), "SELECT 2;".into(), None, None);
        let target = app.tabs[1].id;
        let frame = |app: &mut App, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(900., 550.))),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        let click = |pos, button| {
            let button_event = |pressed| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            vec![
                Event::PointerMoved(pos),
                button_event(true),
                button_event(false),
            ]
        };
        let select_menu_action = |app: &mut App, label: &str| {
            let target_name = app
                .tabs
                .iter()
                .find(|tab| tab.id == target)
                .unwrap()
                .display_name()
                .to_owned();
            let strip = frame(app, vec![]);
            let pos = strip
                .shapes
                .iter()
                .find_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text() == target_name => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap();
            strip.drop_without_applying_deltas();
            frame(app, vec![Event::PointerMoved(pos)]).drop_without_applying_deltas();
            frame(app, click(pos, PointerButton::Secondary)).drop_without_applying_deltas();
            let menu = frame(app, vec![]);
            let pos = menu
                .shapes
                .iter()
                .find_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Opção de menu não encontrada: {label}"));
            menu.drop_without_applying_deltas();
            frame(app, vec![Event::PointerMoved(pos)]).drop_without_applying_deltas();
            frame(app, vec![tab_pointer(pos, true)]).drop_without_applying_deltas();
            frame(app, vec![tab_pointer(pos, false)]).drop_without_applying_deltas();
        };

        select_menu_action(&mut app, "Fixar aba");
        assert_eq!(app.tabs[0].id, target);
        assert!(app.tabs[0].pinned);
        assert_eq!(app.active, active);

        select_menu_action(&mut app, "Renomear aba");
        assert!(matches!(app.dialog, Some(Dialog::RenameTab { id, .. }) if id == target));
        frame(&mut app, vec![]).drop_without_applying_deltas();
        frame(&mut app, vec![Event::Text("Conferência".into())]).drop_without_applying_deltas();
        frame(
            &mut app,
            vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        assert!(app.dialog.is_none());
        assert_eq!(app.tabs[0].display_name(), "Conferência");
        assert_eq!(app.tabs[0].editor.text, "SELECT 2;");
        assert_eq!(app.active, active);

        select_menu_action(&mut app, "Desafixar aba");
        assert!(!app.tabs.iter().find(|tab| tab.id == target).unwrap().pinned);
    }

    #[test]
    fn dragging_tabs_reorders_on_release_and_keeps_the_active_tab() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        for name in ["Primeira", "Segunda", "Terceira"] {
            app.new_tab(Some(name.into()), String::new(), None);
        }
        let order = |app: &App| app.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
        let ids = order(&app);
        let [first, second, third] = [ids[0], ids[1], ids[2]];
        tab_frame(&mut app, 700., vec![]).drop_without_applying_deltas();
        let source = tab_rect(&app, first).center();
        let target = tab_rect(&app, third).right_center() - vec2(2., 0.);
        tab_frame(
            &mut app,
            700.,
            vec![Event::PointerMoved(source), tab_pointer(source, true)],
        )
        .drop_without_applying_deltas();
        tab_frame(&mut app, 700., vec![Event::PointerMoved(target)]).drop_without_applying_deltas();
        assert!(DragAndDrop::has_payload_of_type::<DraggedTab>(&ctx));
        assert_eq!(order(&app), [first, second, third]);
        tab_frame(&mut app, 700., vec![tab_pointer(target, false)]).drop_without_applying_deltas();
        assert_eq!(order(&app), [second, third, first]);
        assert_eq!(app.active, Some(third));

        tab_frame(&mut app, 700., vec![]).drop_without_applying_deltas();
        let source = tab_rect(&app, first).center();
        let target = tab_rect(&app, second).left_center() + vec2(2., 0.);
        tab_frame(
            &mut app,
            700.,
            vec![Event::PointerMoved(source), tab_pointer(source, true)],
        )
        .drop_without_applying_deltas();
        tab_frame(&mut app, 700., vec![Event::PointerMoved(target)]).drop_without_applying_deltas();
        let outside = target + vec2(0., 40.);
        tab_frame(
            &mut app,
            700.,
            vec![Event::PointerMoved(outside), tab_pointer(outside, false)],
        )
        .drop_without_applying_deltas();
        assert_eq!(order(&app), [second, third, first]);

        let close = tab_rect(&app, first).right_center() + vec2(11., 0.);
        tab_frame(
            &mut app,
            700.,
            vec![
                Event::PointerMoved(close),
                tab_pointer(close, true),
                tab_pointer(close, false),
            ],
        )
        .drop_without_applying_deltas();
        assert_eq!(order(&app), [second, third]);
    }

    #[test]
    fn dragging_at_the_edge_scrolls_to_tabs_outside_the_viewport() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        for index in 1..=12 {
            app.new_tab(Some(format!("Consulta {index}")), String::new(), None);
        }
        let first = app.tabs[0].id;
        app.activate(Some(first));
        for _ in 0..2 {
            tab_frame(&mut app, 396., vec![]).drop_without_applying_deltas();
        }
        let source = tab_rect(&app, first).center();
        let edge = pos2(396. - 32. - 3., source.y);
        tab_frame(
            &mut app,
            396.,
            vec![Event::PointerMoved(source), tab_pointer(source, true)],
        )
        .drop_without_applying_deltas();
        tab_frame(&mut app, 396., vec![Event::PointerMoved(edge)]).drop_without_applying_deltas();
        for _ in 0..55 {
            tab_frame(&mut app, 396., vec![]).drop_without_applying_deltas();
        }
        tab_frame(&mut app, 396., vec![tab_pointer(edge, false)]).drop_without_applying_deltas();
        assert!(app.tabs.iter().position(|tab| tab.id == first).unwrap() >= 5);
        assert_eq!(app.active, Some(first));
    }

    #[test]
    fn result_controls_and_partial_warning_stay_in_the_footer() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        app.new_tab(None, String::new(), None);
        let tab = app.tab_mut().unwrap();
        tab.output = Output::Finished(database::QueryResult {
            sets: vec![
                database::ResultSet {
                    columns: vec!["status".into()],
                    rows: vec![vec![Some("ready".into())], vec![Some("deleting".into())]],
                    ..Default::default()
                },
                database::ResultSet::default(),
            ],
            notices: "Aviso do servidor".into(),
            truncated: true,
            elapsed: std::time::Duration::from_micros(68_500),
            ..Default::default()
        });
        let width = 1_100.;
        for (height, fetching) in [(260., false), (420., false), (420., true)] {
            tab.fetch = fetching.then_some(Fetch::All);
            let frame = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width, height))),
                    ..Default::default()
                },
                |ui| {
                    tab.results(ui, "", true, false);
                },
            );
            let filters: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text() == "Filtrar linhas…" => {
                        Some(text.pos.y + text.galley.size().y / 2.)
                    }
                    _ => None,
                })
                .collect();
            assert!(!frame.shapes.iter().any(|painted| matches!(
                &painted.shape,
                Shape::Rect(rect) if rect.rect.top() == 0.
                    && [28., RESULTS_FOOTER_HEIGHT].contains(&rect.rect.height())
                    && rect.rect.width() == width
            )));
            assert_eq!(filters.len(), 1);
            assert!((filters[0] - (height - 16.)).abs() < 3.);
            let glyph_pos = |icon| {
                let label = char::from(icon).to_string();
                frame
                    .shapes
                    .iter()
                    .find_map(|painted| match &painted.shape {
                        Shape::Text(text) if text.galley.text() == label => {
                            Some(text.pos + text.galley.size() * 0.5)
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let collapse = glyph_pos(Icon::ChevronDown);
            assert!((collapse.y - filters[0]).abs() < 3.);
            assert!(collapse.x > glyph_pos(Icon::Download).x);
            let count = if fetching {
                "2 linhas carregadas"
            } else {
                "2 linhas"
            };
            for label in [count, "IDE 68.5 ms", "# 1", "LOBs sob demanda"] {
                let matching: Vec<_> = frame
                    .shapes
                    .iter()
                    .filter_map(|painted| match &painted.shape {
                        Shape::Text(text) if text.galley.text() == label => {
                            Some(text.pos.y + text.galley.size().y / 2.)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(matching.len(), 1);
                assert!((matching[0] - filters[0]).abs() < 3.);
            }
            let has_label = |label| {
                frame.shapes.iter().any(|painted| {
                    matches!(&painted.shape, Shape::Text(text) if text.galley.text() == label)
                })
            };
            let warning = frame
                .shapes
                .iter()
                .find_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text() == "Resultado parcial" => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap();
            assert!((warning.y - filters[0]).abs() < 3.);
            assert!(warning.x < 300.);
            assert!(!has_label("Aviso do servidor"));
            assert!(has_label("ready"));
            assert!(!has_label("Resultados"));
            assert!(!has_label("Mensagens"));
            frame.drop_without_applying_deltas();
            if fetching {
                for events in [
                    vec![Event::PointerMoved(warning), tab_pointer(warning, true)],
                    vec![tab_pointer(warning, false)],
                ] {
                    ctx.run_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                pos2(0., 0.),
                                vec2(width, height),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            tab.results(ui, "", true, false);
                        },
                    )
                    .drop_without_applying_deltas();
                }
                let popup = ctx.run_ui(RawInput::default(), |ui| {
                    tab.results(ui, "", true, false);
                });
                assert!(popup.shapes.iter().any(|painted| {
                    matches!(&painted.shape, Shape::Text(text) if text.galley.text() == "Aviso do servidor")
                }));
                popup.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn oracle_source_tabs_use_object_icons_and_sql_files_use_file_icons() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        app.new_tab(None, String::new(), None);
        let tab = app.tab_mut().unwrap();
        tab.path = Some("consulta.sql".into());
        assert!(matches!(tab_icon(tab), Icon::FileCode));
        tab.path = None;
        for (kind, expected) in [
            ("FUNCTION", Icon::SquareFunction),
            ("PROCEDURE", Icon::SquareLetterP),
            ("PACKAGE BODY", Icon::FileBox),
            ("TYPE BODY", Icon::FileType),
            ("TRIGGER", Icon::DatabaseZap),
        ] {
            let object = dbear_oracle::invalid::Object {
                owner: "APP".into(),
                name: "EXEMPLO".into(),
                kind: kind.into(),
                id: 1,
            };
            tab.oracle_editor = Some(Box::new(
                crate::oracle_object_editor::OracleObjectEditor::new(object, None),
            ));
            assert_eq!(char::from(tab_icon(tab)), char::from(expected));
        }
    }

    #[test]
    fn edited_query_tab_keeps_close_icon_and_highlights_on_hover() {
        for dark in [true, false] {
            let ctx = Context::default();
            let mut app = App::new(&ctx, Ok(settings::Settings::default()));
            theme::apply(&ctx, dark);
            app.new_tab(Some("Consulta".into()), String::new(), None);
            app.tab_mut().unwrap().editor.text = "SELECT 1".into();
            let tab = app.tab().unwrap();
            let p = theme::Palette::new(dark);

            let frame = |events, active| {
                let mut rect = Rect::NOTHING;
                let out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(400., 200.))),
                        events,
                        ..Default::default()
                    },
                    |ui| rect = tab_button(ui, tab, None, active, 32., 180., true).0,
                );
                (rect, out)
            };
            for active in [true, false] {
                let (rect, out) = frame(vec![Event::PointerGone], active);
                let query_icon = char::from(Icon::CodeXml).to_string();
                assert!(out.shapes.iter().any(|painted| matches!(
                    &painted.shape,
                    Shape::Text(text)
                        if text.galley.text() == query_icon
                            && text.galley.job.sections[0].format.font_id == theme::icon_font(17.)
                )));
                let edge = rect.shrink(0.5);
                assert_eq!(
                    out.shapes.iter().any(|painted| matches!(
                        &painted.shape,
                        Shape::Path(path)
                            if path.points == [
                                pos2(edge.left(), rect.bottom()),
                                edge.left_top(),
                                edge.right_top(),
                                pos2(edge.right(), rect.bottom()),
                            ] && !path.closed
                    )),
                    active
                );
                let close_at = rect.right_center() - vec2(14., 0.);
                assert!(!out.shapes.iter().any(|painted| matches!(
                    &painted.shape,
                    Shape::Circle(dot) if dot.center == close_at && dot.radius == 3.5
                )));
                out.drop_without_applying_deltas();

                for pointer in [rect.center(), close_at] {
                    let (_, out) = frame(vec![Event::PointerMoved(pointer)], active);
                    let mut fills = out
                        .shapes
                        .iter()
                        .filter_map(|painted| match &painted.shape {
                            Shape::Rect(fill) => Some(fill),
                            _ => None,
                        });
                    let background = if active { p.surface } else { p.hover };
                    assert!(fills.clone().any(|fill| fill.rect == rect
                        && fill.fill == background
                        && fill.corner_radius == CornerRadius::ZERO));
                    let below_close = pos2(close_at.x, rect.bottom() - 1.);
                    assert_eq!(
                        fills
                            .rfind(|fill| fill.rect.contains(below_close))
                            .unwrap()
                            .fill,
                        background,
                    );
                    out.drop_without_applying_deltas();
                }
            }
        }
    }
}
