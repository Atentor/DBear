use crate::model::*;
use database::TlsMode;
use egui::{
    Align, CentralPanel, Frame, Layout, Margin, Panel, RichText, ScrollArea, Sense, Ui,
    ViewportCommand, vec2,
};
#[cfg(test)]
use egui::{Key, Modifiers};
use shortcuts::{Action, bindings};
use theme::{Icon, bold};
use ui::{Kind, action, bar, glyph, palette, tool};

#[path = "help_dialog.rs"]
mod help_dialog;
#[path = "key_dispatch.rs"]
mod key_dispatch;
#[path = "main_actions.rs"]
mod main_actions;
#[path = "title_bar.rs"]
mod title_bar;

const WORKSPACE_BAR_HEIGHT: f32 = 32.;
const MAIN_ACTIONS_BOTTOM_PADDING: i8 = 1;
#[cfg(test)]
const MAIN_ACTIONS_HEIGHT: f32 = WORKSPACE_BAR_HEIGHT + MAIN_ACTIONS_BOTTOM_PADDING as f32;
const STATUS_HEIGHT: f32 = 32.;

/// Only visible profiles need text layout. Keep the row and its actions alive
/// when scrolled out of view, as its expanded tree can still be visible.
fn paint_profile(
    ui: &Ui,
    conn: &Connection,
    resp: &egui::Response,
    selected: bool,
    line_extra: f32,
) -> egui::Pos2 {
    let r = resp.rect;
    let pt = r.left_top() + vec2(0., 12. + line_extra * 0.5);
    let arrow_center = pt + vec2(9., 0.);
    if !ui.is_rect_visible(r) {
        return arrow_center;
    }
    let p = theme::Palette::for_profile(ui.visuals().dark_mode, conn.profile.accent);
    let hovered = resp
        .hover_pos()
        .is_some_and(|pos| resp.interact_rect.contains(pos));
    if selected || hovered || resp.has_focus() || resp.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(r, 6, if selected { p.tint } else { p.hover });
    }
    glyph(
        ui,
        arrow_center,
        if conn.open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        ui::TREE_ARROW_SIZE,
        p.accent,
    );
    glyph(ui, pt + vec2(26., 0.), Icon::Database, 15., p.accent);
    let tx = conn.live.as_ref().map(|l| l.activity.transaction);
    let prefix = if conn.profile.production {
        "PRODUÇÃO · "
    } else {
        ""
    };
    let state = match tx {
        Some(Transaction::Open) => "TX aberta · ",
        Some(Transaction::Aborted) => "TX abortada · ",
        Some(Transaction::Unknown) => "TX incerta · ",
        _ => "",
    };
    let name_color = if conn.profile.production {
        p.danger
    } else if selected {
        p.accent
    } else {
        p.text
    };
    let paint = ui.painter_at(r);
    for (label, font, color, y, left_inset, right_inset) in [
        (
            format!("{prefix}{state}{}", conn.profile.name),
            bold(13.),
            name_color,
            0.,
            39.,
            if conn.profile.read_only { 38. } else { 20. },
        ),
        (
            conn.context_label(),
            egui::FontId::proportional(12.),
            p.muted,
            18. + line_extra,
            8.,
            6.,
        ),
        (
            format!(
                "{} · {}",
                profile_driver(&conn.profile),
                conn.profile.endpoint_label()
            ),
            egui::FontId::proportional(12.),
            p.muted,
            35. + 2. * line_extra,
            8.,
            6.,
        ),
    ] {
        let mut text = egui::text::LayoutJob::simple_singleline(label, font, color);
        text.wrap = egui::text::TextWrapping::truncate_at_width(
            (r.width() - left_inset - right_inset).max(1.),
        );
        let line = paint.layout_job(text);
        paint.galley(pt + vec2(left_inset, y - line.size().y * 0.5), line, color);
    }
    let status = egui::pos2(r.right() - 10., pt.y);
    if conn.profile.read_only {
        glyph(ui, status - vec2(18., 0.), Icon::Lock, 14., p.accent);
    }
    if conn.connecting.is_some() || conn.live.as_ref().is_some_and(|live| live.loading) {
        glyph(ui, status, Icon::Clock, 13., p.accent);
    } else {
        ui.painter().circle_filled(
            status,
            4.5,
            if conn.live.is_some() {
                egui::Color32::from_rgb(34, 153, 78)
            } else {
                egui::Color32::from_gray(128)
            },
        );
    }
    arrow_center
}

/// A conservative region around the pointer with the same set of widgets.
/// Compute it once during layout so each native move needs just one bounds
/// check. Include hover-only and disabled controls, which can have tooltips.
fn hover_area(ctx: &egui::Context) -> Option<egui::Rect> {
    let radius = ctx.global_style().interaction.interact_radius;
    ctx.viewport(|view| {
        let pos = view.input.pointer.hover_pos()?;
        let mut area = view.input.content_rect();
        for (layer, widgets) in view.this_pass.widgets.layers() {
            if !layer.order.allow_interaction() {
                continue;
            }
            for widget in widgets {
                let mut r = widget.interact_rect;
                if r.is_negative() {
                    continue;
                }
                if r.contains(pos) {
                    area = area.intersect(r);
                    continue;
                }
                // egui can pick a nearby button even outside its bounds.
                // In the gap between controls the nearest one can change.
                if widget.enabled && widget.sense.interactive() {
                    r = r.expand(radius);
                }
                if !area.intersects(r) {
                    continue;
                }
                // Exclude overlapping neighbours too, e.g. the close button
                // inside a tab. DBear lays out its controls in screen points.
                if r.bottom() < pos.y {
                    area.min.y = r.bottom();
                } else if r.top() > pos.y {
                    area.max.y = r.top();
                } else if r.right() < pos.x {
                    area.min.x = r.right();
                } else if r.left() > pos.x {
                    area.max.x = r.left();
                } else {
                    return Some(egui::Rect::NOTHING);
                }
            }
        }
        // A point on a shared edge can belong to either control.
        Some(area.shrink(0.5))
    })
}

/// Treat a discrete wheel notch as a complete movement in this frame.
/// egui otherwise interpolates line deltas across many repaints. Marking
/// the start keeps egui's normal line distance, axis modifiers and nested
/// scroll handling. Pixel input and gestures from the OS are untouched.
pub(crate) fn direct_wheel_steps(input: &mut egui::RawInput) {
    use egui::{Event, MouseWheelSource, MouseWheelUnit, TouchPhase};
    let Some(first) = input.events.iter().position(|e| {
        matches!(e, Event::MouseWheel {
            unit: MouseWheelUnit::Line, phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel | MouseWheelSource::Unknown,
            modifiers, ..
        } if !modifiers.command && !modifiers.ctrl)
    }) else {
        return;
    };
    let mut start = input.events[first].clone();
    if let Event::MouseWheel { phase, delta, .. } = &mut start {
        *phase = TouchPhase::Start;
        *delta = egui::Vec2::ZERO;
    }
    input.events.insert(first, start);
}

#[cfg(any(target_os = "macos", test))]
fn route_macos_quit(input: &mut egui::RawInput) {
    let mut close = false;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key: egui::Key::Q,
            modifiers,
            pressed,
            repeat,
            ..
        } = event
            && modifiers.matches_exact(egui::Modifiers::MAC_CMD)
        {
            close |= *pressed && !*repeat;
            return false;
        }
        true
    });
    if close {
        input
            .viewports
            .entry(input.viewport_id)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
    }
}

impl App {
    pub(crate) fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        #[cfg(target_os = "macos")]
        route_macos_quit(input);
        self.capture_shortcut(&mut input.events);
        direct_wheel_steps(input);
    }

    pub(crate) fn on_exit(&mut self) {
        #[cfg(any(
            all(windows, target_arch = "x86_64"),
            target_os = "linux",
            target_os = "macos"
        ))]
        self.updater.take();
        if !self.exit {
            let _ = self.flush_workspace();
        }
    }

    pub(crate) fn run_logic(&mut self, ctx: &egui::Context) {
        if self.exit || ctx.current_pass_index() > 0 {
            return;
        }
        if matches!(self.dialog, Some(Dialog::SavingWorkspace(_))) {
            if self.save_before_exit() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            return;
        }
        let old_layout = self.layout;
        let interacted = ctx.input(|i| {
            self.layout.update_window(i.viewport());
            i.pointer.any_down()
                || i.events.iter().any(|e| {
                    !matches!(
                        e,
                        egui::Event::PointerMoved(_)
                            | egui::Event::MouseMoved(_)
                            | egui::Event::PointerGone
                    )
                })
        });
        let closing = ctx.input(|i| i.viewport().close_requested());
        let debugging = self.tab().is_some_and(|tab| tab.debugger.is_some());
        let panel_key = self.panel_shortcut(ctx);
        let handled = !closing
            && !debugging
            && !panel_key
            && self.dialog.is_none()
            && ctx.memory(|m| m.top_modal_layer().is_none())
            && self.prioritize_navigation(ctx);
        self.poll();
        if self.finish_exit_check() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if closing {
            if !self.request_exit() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            return;
        }
        self.autosave_workspace(interacted);
        if interacted || self.layout != old_layout {
            self.schedule_workspace();
        }
        #[cfg(any(
            all(windows, target_arch = "x86_64"),
            target_os = "linux",
            target_os = "macos"
        ))]
        if let Some(updater) = &mut self.updater {
            updater.poll(ctx);
        }
        if self.tab_press.is_some() {
            // The mouse gesture may still become a drag. Do not let the
            // editor reinterpret the execute or close shortcut as an edit.
            let keys = bindings(ctx);
            for action in [
                Action::Execute,
                Action::ExecuteScript,
                Action::ExecuteSelectionOrScript,
                Action::CloseTab,
                Action::CloseAll,
            ] {
                keys.consume(ctx, action);
            }
            return;
        }
        if handled
            || panel_key
            || self.dialog.is_some()
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return;
        }
        if let Some(debugger) = self.tab_mut().and_then(|tab| tab.debugger.as_mut())
            && debugger.shortcut(ctx)
        {
            return;
        }
        if debugging && self.prioritize_navigation(ctx) {
            return;
        }
        self.dispatch_shortcut(ctx, debugging);
    }

    pub(crate) fn draw_ui(&mut self, ui: &mut Ui) {
        crate::ui_diagnostics::ui_pass();
        if !self.exit {
            self.window_ui(ui);
        }
    }
}

enum Nav {
    Schema(Id),
    Connect(Id),
    Login(Id),
    New(Id),
    Disconnect(Id),
    ForgetPassword(Id),
    Forget(Id),
    Refresh(Id),
    Object(Id, explorer::Action),
}

impl App {
    fn prioritize_navigation(&mut self, ctx: &egui::Context) -> bool {
        // Apply navigation before a background file or DDL result decides
        // whether its originating view is still in the foreground.
        if self.tab_press.is_some() {
            self.early_tab_click = self.apply_tab_click(ctx);
            return self.tab_press.is_some();
        }
        let keys = bindings(ctx);
        if keys.consume(ctx, Action::NewConnection) {
            self.login(None);
        } else if keys.consume(ctx, Action::NewQuery) {
            self.new_tab(None, String::new(), self.selected);
        } else {
            // A single input batch can contain multiple Ctrl+Tab presses
            // over RDP. Visit only the final editor, preserving every step.
            let backward = keys.count(ctx, Action::PreviousTab);
            let forward = keys.count(ctx, Action::NextTab);
            if forward == 0 && backward == 0 {
                self.early_tab_click = self.apply_tab_click(ctx);
                // An unconfirmed press can still become a drag. Never run
                // a query or close a tab against that temporary selection.
                return self.tab_press.is_some();
            }
            if !self.tabs.is_empty() {
                let previous = self.active;
                self.step_tabs(forward, backward);
                if self.active != previous {
                    crate::ui_diagnostics::tab_selected(crate::ui_diagnostics::TabSource::Shortcut);
                }
            }
        }
        true
    }

    pub(crate) fn workspace_ui(&mut self, ui: &mut Ui) {
        if matches!(self.dialog, Some(Dialog::SavingWorkspace(_))) {
            self.pointer.area.set(None);
            self.dialogs(ui.ctx());
        } else if !self.exit {
            self.shell(ui);
        }
    }

    fn refresh_current_view(&mut self) {
        if self.tab().is_some_and(|tab| tab.admin.is_some()) {
            self.refresh_admin();
        } else if self.tab().is_some_and(|tab| tab.invalid_objects.is_some()) {
            self.refresh_invalid_objects();
        } else if self.tab().is_some_and(|tab| tab.sessions.is_some()) {
            self.refresh_sessions();
        } else if self.tab().is_some_and(|tab| tab.object.is_some()) {
            self.reload_object();
        } else if let Some(id) = self.selected {
            self.refresh(id);
        } else {
            self.choose(ChooseAction::Refresh);
        }
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.dark = !self.dark;
        theme::apply(ctx, self.dark);
        self.persist();
    }

    pub(crate) fn request_exit(&mut self) -> bool {
        self.persist_operations();
        if self.tabs.iter().any(Tab::compiling_oracle) {
            self.notice = Some("Aguarde a conclusão da recompilação antes de sair.".into());
            return false;
        }
        if self.writing_preferences() {
            self.notice = Some("Aguarde a gravação das configurações antes de sair.".into());
            return false;
        }
        if self.script_pending() {
            self.notice = Some("Aguarde a operação com o script antes de sair.".into());
            return false;
        }
        if matches!(&self.dialog, Some(Dialog::Backup(form)) if form.running())
            || matches!(&self.dialog, Some(Dialog::MysqlBackup(form)) if form.running())
            || matches!(&self.dialog, Some(Dialog::Export(export)) if export.running())
            || matches!(&self.dialog, Some(Dialog::DataPump(form)) if form.running())
            || matches!(
                self.dialog,
                Some(
                    Dialog::CheckingExit(_)
                        | Dialog::ExitTransaction(_)
                        | Dialog::ResolveTransaction(_)
                        | Dialog::ConfirmTransaction(..)
                )
            )
        {
            return false;
        }
        // Ask each actual session, including profiles with no editor tabs left.
        // A parser cannot infer the transaction state of arbitrary SQL scripts.
        let mut checking = false;
        for live in self.connections.iter_mut().filter_map(|c| c.live.as_mut()) {
            // An operation in one session must not hide a pending transaction
            // on another. Never enqueue an overlapping command on a busy worker.
            if live.busy() && live.activity.pending.is_none() {
                continue;
            }
            if live.activity.pending.is_none()
                && live.transaction_request(TxRequest::Inspect).is_err()
            {
                live.activity.transaction = Transaction::Unknown;
            }
            checking = true;
        }
        if checking {
            self.dialog = Some(Dialog::CheckingExit(std::time::Instant::now()));
            return false;
        }
        self.review_before_exit()
    }

    pub(crate) fn finish_exit_check(&mut self) -> bool {
        let Some(Dialog::CheckingExit(start)) = &self.dialog else {
            return false;
        };
        if self.connections.iter().any(|c| {
            c.live
                .as_ref()
                .is_some_and(|l| l.activity.pending.is_some())
        }) {
            let timeout = std::time::Duration::from_secs(4);
            if start.elapsed() >= timeout {
                self.dialog = Some(Dialog::ExitTransaction(
                    "Uma sessão não respondeu. O resultado de operações enviadas é incerto. Verifique o banco antes de repetir qualquer operação. Ao sair, alterações pendentes poderão ser perdidas.".into(),
                ));
            } else {
                self.ctx
                    .request_repaint_after(timeout.saturating_sub(start.elapsed()));
            }
            return false;
        }
        self.dialog = None;
        self.review_before_exit()
    }

    fn review_before_exit(&mut self) -> bool {
        for c in &self.connections {
            let Some(live) = &c.live else { continue };
            if !live.busy()
                && matches!(
                    live.activity.transaction,
                    Transaction::Open | Transaction::Aborted
                )
            {
                self.dialog = Some(Dialog::ResolveTransaction(c.id));
                return false;
            }
        }
        if let Some(c) = self.connections.iter().find(|c| {
            c.live
                .as_ref()
                .is_some_and(|l| l.activity.transaction == Transaction::Unknown)
        }) {
            self.dialog = Some(Dialog::ExitTransaction(format!(
                "Não foi possível verificar todas as transações, incluindo a de {}. Alterações pendentes poderão ser perdidas.",
                c.profile.name
            )));
            return false;
        }
        if self.tabs.iter().any(|t| {
            t.design.is_some()
                || t.grid.dirty()
                || t.running()
                || t.controlling_session()
                || t.debug_active()
        }) || self
            .connections
            .iter()
            .any(|c| c.live.as_ref().is_some_and(Live::busy))
        {
            self.dialog = Some(Dialog::Exit);
            return false;
        }
        self.save_before_exit()
    }

    pub(crate) fn resolve_transaction(&mut self, id: Id, request: TxRequest) {
        let exiting = match self.dialog {
            Some(Dialog::ResolveTransaction(target)) if target == id => true,
            Some(Dialog::ConfirmTransaction(target, action))
                if target == id && action == request =>
            {
                false
            }
            _ => return,
        };
        self.dialog = None;
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        else {
            self.notice = Some("A sessão foi encerrada. Verifique o banco.".into());
            return;
        };
        match live.transaction_request(request) {
            Ok(()) if exiting => {
                self.dialog = Some(Dialog::CheckingExit(std::time::Instant::now()))
            }
            Ok(()) => self.confirmation = None,
            Err(error) => self.notice = Some(error),
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_for_exit_save(&mut self) {
        let now = std::time::Instant::now();
        while !self.exit && matches!(self.dialog, Some(Dialog::SavingWorkspace(_))) {
            assert!(now.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.save_before_exit();
        }
    }

    fn save_before_exit(&mut self) -> bool {
        let started = matches!(self.dialog, Some(Dialog::SavingWorkspace(true)));
        self.dialog = Some(Dialog::SavingWorkspace(started));
        match self.stop_debuggers_for_exit() {
            Ok(true) => {}
            Ok(false) => return false,
            Err(error) => {
                self.dialog = Some(Dialog::ExitTransaction(error));
                return false;
            }
        }
        match self.save_for_exit(started) {
            Ok(done) => self.exit = done,
            Err(error) => {
                self.dialog = Some(Dialog::ExitWithoutSaving(format!(
                    "Não foi possível salvar a área de trabalho. {error} Se sair agora, você poderá perder os últimos rascunhos SQL. Cancele para salvar os scripts em arquivos ou tentar novamente."
                )));
            }
        }
        self.exit
    }

    pub(crate) fn profile_accent(&self, connection: Option<Id>) -> Option<u32> {
        self.connection(connection).and_then(|c| c.profile.accent)
    }

    fn workspace_accent(&self) -> Option<u32> {
        self.profile_accent(self.tab().map_or(self.selected, |tab| tab.connection))
    }

    pub fn shell(&mut self, ui: &mut Ui) {
        self.pointer.area.set(None);
        let early_tab = self
            .early_tab_click
            .take()
            .or_else(|| self.apply_tab_click(ui.ctx()));
        self.tab_targets.clear();
        let chrome_tab = self.active;
        let chrome_profile = self.tab().map_or(self.selected, |tab| tab.connection);
        let initial_accent = self.workspace_accent();
        theme::set_profile_accent(ui.ctx(), initial_accent);
        theme::color_profile(ui, initial_accent);
        let p = palette(ui);
        ui.spacing_mut().item_spacing = vec2(0., 0.);
        let workspace_bar_height = WORKSPACE_BAR_HEIGHT.max(
            ui.text_style_height(&egui::TextStyle::Button)
                .max(ui::text_line_height(ui, bold(13.)))
                + 10.,
        );
        let status_height =
            STATUS_HEIGHT.max(ui::text_line_height(ui, egui::FontId::proportional(12.)) + 10.);
        Panel::bottom("status")
            .exact_size(status_height)
            .frame(Frame::NONE.fill(p.subtle))
            .show_separator_line(true)
            .show(ui, |ui| self.status(ui, status_height));
        if self.sidebar {
            self.layout.explorer_width = Panel::left("explorer")
                .default_size(self.layout.explorer_width)
                .resizable(true)
                .size_range(196.0..=(ui.available_width() * 0.42).max(196.))
                .frame(Frame::NONE.fill(p.subtle))
                .show_separator_line(true)
                .show(ui, |ui| {
                    theme::color_profile(ui, self.profile_accent(self.selected));
                    self.navigator(ui);
                })
                .response
                .rect
                .width();
        }
        Panel::top("main-actions")
            .exact_size(workspace_bar_height + f32::from(MAIN_ACTIONS_BOTTOM_PADDING))
            .frame(Frame::NONE.fill(p.subtle).inner_margin(Margin {
                bottom: MAIN_ACTIONS_BOTTOM_PADDING,
                ..Margin::ZERO
            }))
            .show_separator_line(true)
            .show(ui, |ui| self.main_actions(ui, workspace_bar_height));
        Panel::top("header")
            .frame(Frame::NONE.fill(p.bg))
            .exact_size(workspace_bar_height)
            .show_separator_line(chrome_tab.is_none())
            .show(ui, |ui| {
                bar(ui, workspace_bar_height, 0., p.bg, |ui| {
                    ui.spacing_mut().interact_size.y = workspace_bar_height;
                    let widgets = &mut ui.visuals_mut().widgets;
                    for widget in [
                        &mut widgets.inactive,
                        &mut widgets.hovered,
                        &mut widgets.active,
                        &mut widgets.open,
                    ] {
                        widget.corner_radius = egui::CornerRadius::ZERO;
                        widget.bg_stroke = egui::Stroke::NONE;
                    }
                    let strip = ui.max_rect();
                    let visible_active = ui
                        .with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 0.;
                            if self.tabs.len() > 1 {
                                self.open_tabs_menu(ui, early_tab);
                            }
                            self.tabstrip(ui, early_tab)
                        })
                        .inner;
                    if chrome_tab.is_some() {
                        let baseline = strip.with_min_y(strip.bottom() - 1.);
                        if let Some(active) = visible_active {
                            ui.painter().rect_filled(
                                baseline.with_max_x(active.left()),
                                0,
                                p.accent,
                            );
                            ui.painter().rect_filled(
                                baseline.with_min_x(active.right()),
                                0,
                                p.accent,
                            );
                        } else {
                            ui.painter().rect_filled(baseline, 0, p.accent);
                        }
                    }
                });
            });
        if let Some(msg) = self.notice.as_ref() {
            let color = p.danger;
            let mut close = false;
            Panel::top("notice")
                .frame(Frame::NONE.fill(p.bg).inner_margin(Margin::symmetric(9, 2)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if tool(ui, Icon::X, "Fechar aviso") {
                            close = true;
                        }
                        ui.add(egui::Label::new(RichText::new(msg).color(color)).truncate())
                            .on_hover_text(msg);
                    });
                });
            if close {
                self.notice = None;
                self.confirmation = None;
            }
        }
        // Keyboard/accessibility activation and buttons that create or close a
        // tab can change the workspace while the header is already on the painter.
        let accent = self.workspace_accent();
        if accent != initial_accent {
            theme::set_profile_accent(ui.ctx(), accent);
            theme::color_profile(ui, accent);
        }
        let chrome_matches = chrome_tab == self.active
            && chrome_profile == self.tab().map_or(self.selected, |tab| tab.connection);
        if !chrome_matches {
            ui.ctx()
                .request_discard("Atualizar a barra junto com a aba ativa");
            if ui.ctx().will_discard() {
                return;
            }
        }
        CentralPanel::default()
            .frame(Frame::NONE.fill(p.surface))
            .show(ui, |ui| {
                if self.active.is_some() {
                    self.workspace(ui);
                } else {
                    self.home(ui);
                }
            });
        crate::ui_diagnostics::tab_painted(chrome_matches && chrome_tab == self.active);
        self.grid_request();
        self.dialogs(ui.ctx());
        if self.dialog.is_none()
            && ui.memory(|m| m.top_modal_layer().is_some())
            && self
                .tab()
                .is_some_and(|tab| tab.script_editor() && tab.editor.has_focus(ui.ctx()))
        {
            // egui releases the modal layer at the end of the pass.
            ui.ctx()
                .request_discard("Restaurar foco do editor após fechar a janela");
            ui.ctx().request_repaint();
        }
        if self.pointer.area.get().is_none()
            && let Some(tab) = self.tab().filter(|tab| tab.script_editor())
            && let Some(rect) = tab.editor.passive_text_rect()
        {
            self.pointer.set_region(rect, ui.pixels_per_point());
        }
        if self.dialog.is_some()
            || egui::Popup::is_any_open(ui.ctx())
            || ui.ctx().any_popup_open() // Includes the editor's completion list.
            || ui.memory(|m| m.top_modal_layer().is_some())
            || ui.input(|i| i.pointer.any_down() || !i.modifiers.is_none() || i.is_scrolling())
        {
            self.pointer.area.set(None);
        } else if self.pointer.area.get().is_none()
            && let Some(region) = hover_area(ui.ctx())
        {
            self.pointer.set_region(region, ui.pixels_per_point());
        }
    }

    fn status(&mut self, ui: &mut Ui, height: f32) {
        let p = palette(ui);
        let mut change = None;
        let mut inspect = None;
        bar(ui, height, 10., p.subtle, |ui| {
            let label = |ui: &mut Ui, s: &str| ui.label(RichText::new(s).color(p.muted).size(12.));
            let conn = self.connection(self.tab().map_or(self.selected, |t| t.connection));
            let production = conn.is_some_and(|c| c.profile.production);
            if conn.is_some_and(|c| c.profile.read_only) {
                ui.colored_label(p.warning, "CONSULTA")
                    .on_hover_text(crate::model::admin::READ_ONLY);
                ui::spacer(ui);
            }
            if production {
                ui.label(RichText::new("PRODUÇÃO").size(12.).color(p.danger).strong());
                ui::spacer(ui);
            }
            if let Some(message) = self
                .script_operation_status()
                .or_else(|| self.definition_loading())
            {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width().min(175.), 18.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(message).color(p.muted).size(12.))
                                .truncate(),
                        )
                        .on_hover_text(message);
                    },
                );
                ui::spacer(ui);
            }
            if let Some(debugger) = self.tab().and_then(|tab| tab.debugger.as_ref()) {
                ui.label(theme::icon(Icon::Bug, 14., p.accent));
                label(ui, "Depuração");
                ui::spacer(ui);
                ui.add(
                    egui::Label::new(RichText::new(debugger.destination.as_str()).size(12.))
                        .truncate(),
                )
                .on_hover_text("Conexões independentes da sessão SQL e de sua transação.");
                return;
            }
            if let Some(c) = conn {
                let mut enabled = c.profile.autocommit;
                let label = RichText::new("Autocommit").size(12.).color(if enabled {
                    p.text
                } else {
                    p.warning
                });
                let checkbox = egui::Checkbox::new(&mut enabled, label);
                if ui.add_enabled(self.can_change_autocommit(c), checkbox)
                    .on_hover_text(format!("{} · Desmarque para controlar a transação de todas as abas com Commit e Rollback na barra superior.", c.profile.name))
                    .on_disabled_hover_text("Aguarde o término da operação e finalize a transação antes de mudar o autocommit.")
                    .changed()
                {
                    change = Some((c.id, enabled));
                }
                ui::spacer(ui);
            }
            let (r, _) = ui.allocate_exact_size(vec2(12., 12.), Sense::hover());
            let live = conn.and_then(|c| c.live.as_ref());
            ui.painter().circle_filled(
                r.center(),
                3.8,
                if live.is_some() { p.accent } else { p.muted },
            );
            if let (Some(c), Some(l)) = (conn, live) {
                let state = &l.activity;
                let color = match state.transaction {
                    Transaction::Idle => p.muted,
                    Transaction::Open => p.warning,
                    Transaction::Aborted | Transaction::Unknown => p.danger,
                };
                ui.label(RichText::new(state.label()).size(12.).color(color)).on_hover_text(
                    format!("Sessão {} de {} · As abas SQL deste perfil compartilham a mesma transação.", state.number, c.profile.name)
                );
                if state.transaction == Transaction::Unknown {
                    ui.add_space(4.);
                    if ui
                        .add_enabled_ui(self.transaction_ready(c), |ui| {
                            action(ui, Icon::RefreshCw, "Verificar", Kind::Primary)
                                .on_hover_text("Consultar novamente o estado da transação.")
                                .clicked()
                        })
                        .inner
                    {
                        inspect = Some(c.id);
                    }
                }
                ui::spacer(ui);
                let compact = ui.available_width() < 680.;
                if ui.available_width() >= 470. {
                    label(
                        ui,
                        &if compact {
                            profile_driver(&c.profile).to_string()
                        } else {
                            format!("{} {}", profile_driver(&c.profile), l.info.version)
                        },
                    );
                    ui::spacer(ui);
                }
                let db = format!("{} · {}", c.profile.name, c.context_label());
                let limit = if ui.available_width() < 370. {
                    12
                } else if compact {
                    20
                } else {
                    34
                };
                label(ui, &short(&db, limit)).on_hover_text(db);
                ui::spacer(ui);
                match c.profile.tls {
                    TlsMode::VerifyFull => {
                        ui.label(theme::icon(Icon::Lock, 13., p.accent));
                        label(ui, "TLS verificado")
                            .on_hover_text("Certificado e host verificados.");
                    }
                    TlsMode::Require => {
                        ui.label(theme::icon(Icon::Lock, 13., p.warning));
                        ui.label(
                            RichText::new("TLS sem verificação")
                                .color(p.warning)
                                .size(12.),
                        )
                        .on_hover_text(
                            "Conexão criptografada sem verificação da identidade do servidor.",
                        );
                    }
                    TlsMode::Disable => {
                        ui.label(RichText::new("Sem TLS").color(p.warning).size(12.));
                    }
                }
                ui::spacer(ui);
                // A transient banner above the grid would move the next row
                // under the pointer just as the user was about to click it.
                if let Some((message, at)) = self.confirmation.as_ref()
                    && let Some(remaining) =
                        std::time::Duration::from_secs(5).checked_sub(at.elapsed())
                    && self.notice.is_none()
                {
                    ui.ctx().request_repaint_after(remaining);
                    ui.label(theme::icon(Icon::Check, 14., p.accent));
                    ui.add(
                        egui::Label::new(RichText::new(message).size(12.).color(p.accent))
                            .truncate(),
                    )
                    .on_hover_text(message);
                    return;
                }
                if ui.available_width() < 100. {
                    return;
                }
                if ui.available_width() >= 250. {
                    let time = milliseconds(l.info.connect_elapsed);
                    let time = if ui.available_width() > 325. {
                        format!("Conexão {time}")
                    } else {
                        time
                    };
                    label(ui, &time).on_hover_text(
                        "Tempo para conectar ao servidor, sem o carregamento do catálogo.",
                    );
                }
                if ui.available_width() > 420. {
                    ui::spacer(ui);
                    if self.tab().is_some_and(|tab| tab.invalid_objects.is_some()) {
                        label(ui, "Objetos inválidos")
                            .on_hover_text("A recompilação usa uma conexão própria com o Oracle.");
                    } else if self.tab().is_some_and(|tab| {
                        tab.oracle_editor.is_some()
                            && (tab.object.is_none() || tab.object_script_page())
                    }) {
                        label(ui, "Editor de objeto")
                            .on_hover_text("A recompilação usa uma conexão própria com o Oracle.");
                    } else if self.tab().is_some_and(|tab| tab.sessions.is_some()) {
                        label(ui, "Monitor de sessões")
                            .on_hover_text("O monitor usa uma conexão própria com o servidor.");
                    } else {
                        label(ui, "Sessão compartilhada").on_hover_text(
                            "As abas SQL desta conexão compartilham transações, SET e tabelas temporárias.",
                        );
                    }
                }
            } else if let Some(c) = conn.filter(|c| c.can_resume()) {
                if c.connecting.is_some() {
                    label(ui, "Reconectando…");
                } else {
                    label(ui, "Reconexão ao usar").on_hover_text(
                        "A próxima solicitação abre uma nova sessão no mesmo banco e schema. Transações e cursores da sessão anterior não podem ser retomados.",
                    );
                }
            } else if conn.is_some_and(|c| c.connecting.is_some()) {
                label(ui, "Conectando…");
            } else {
                label(ui, "Desconectado");
            }
            let driver = conn.map_or("SQL", |c| profile_driver(&c.profile));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.script_pending() {
                    ui::busy(ui);
                }
                #[cfg(any(
                    all(windows, target_arch = "x86_64"),
                    target_os = "linux",
                    target_os = "macos"
                ))]
                if let Some(updater) = &mut self.updater {
                    updater.status(ui);
                    if ui.available_width() >= 195. {
                        ui::spacer(ui);
                    }
                }
                if ui.available_width() < 180. {
                    return;
                }
                if let Some(design) = self.tab().and_then(|tab| tab.design.as_ref()) {
                    label(ui, design.title());
                    ui.label(theme::icon(design.icon(), 14., p.muted));
                } else if let Some(object) = self.tab().and_then(|tab| tab.object.as_ref()) {
                    label(ui, object.page_label());
                    ui.label(theme::icon(object.spec.icon, 14., p.muted));
                } else if self.tab().is_some_and(|tab| tab.invalid_objects.is_some()) {
                    label(ui, "Objetos inválidos");
                    ui.label(theme::icon(Icon::FileWarning, 14., p.muted));
                } else if self.tab().is_some_and(|tab| tab.sessions.is_some()) {
                    label(ui, "Sessões");
                    ui.label(theme::icon(Icon::Activity, 14., p.muted));
                } else if let Some(tab) = self.tab() {
                    label(ui, "SQL");
                    ui::spacer(ui);
                    label(ui, "UTF-8");
                    ui::spacer(ui);
                    let (line, col) = tab.editor.cursor();
                    label(ui, &format!("Ln {line}, Col {col}"));
                } else {
                    label(ui, driver);
                    ui.label(theme::icon(Icon::Database, 14., p.muted));
                }
            });
        });
        if let Some((id, enabled)) = change {
            self.set_autocommit(id, enabled);
        }
        if let Some(id) = inspect {
            self.request_transaction(id, TxRequest::Inspect);
        }
    }

    fn request_transaction(&mut self, id: Id, request: TxRequest) {
        if request == TxRequest::Inspect {
            if let Some(live) = self
                .connections
                .iter_mut()
                .find(|c| c.id == id)
                .and_then(|c| c.live.as_mut())
            {
                self.notice = live.transaction_request(request).err();
            }
        } else {
            self.dialog = Some(Dialog::ConfirmTransaction(id, request));
        }
    }

    fn request_disconnect(&mut self, id: Id) {
        if self
            .connection(Some(id))
            .and_then(|c| c.live.as_ref())
            .is_some_and(Live::busy)
            || self.tabs.iter().any(|t| {
                t.connection == Some(id) && (t.controlling_session() || t.compiling_oracle())
            })
        {
            self.notice =
                Some("Aguarde a operação ou cancele a consulta antes de desconectar.".into());
        } else {
            self.dialog = Some(Dialog::Disconnect(id));
        }
    }

    fn navigator(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let retry_hint = self.refresh_tooltip("Tentar atualizar o catálogo novamente");
        let mut nav = None;
        let header_height = 34_f32.max(ui::text_line_height(ui, bold(14.)) + 10.);
        let profile_line_extra = (ui::text_line_height(ui, bold(13.)) - 18.).max(0.);
        bar(ui, header_height, 10., p.subtle, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.selected.is_some()
                    && tool(
                        ui,
                        Icon::RefreshCw,
                        &self.refresh_tooltip("Atualizar catálogo"),
                    )
                {
                    nav = self.selected.map(Nav::Refresh);
                }
                self.explorer_connection_actions(ui);
                let enabled = self.selected.is_some();
                let read_only = self
                    .selected
                    .is_some_and(|id| self.connection_read_only(id));
                let hint = if read_only {
                    "Desativar modo somente leitura na IDE"
                } else {
                    "Ativar modo somente leitura na IDE"
                };
                let response = ui
                    .add_enabled_ui(enabled, |ui| action(ui, Icon::Lock, "", Kind::Plain))
                    .inner;
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, enabled, read_only, hint)
                });
                if response
                    .on_hover_text(hint)
                    .on_disabled_hover_text("Selecione um perfil no Explorador")
                    .clicked()
                    && let Some(id) = self.selected
                {
                    self.toggle_connection_read_only(id);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(RichText::new("Explorador").font(bold(14.))).truncate(),
                    );
                });
            });
        });
        Frame::NONE
            .inner_margin(Margin::symmetric(8, 1))
            .show(ui, |ui| {
                Frame::NONE
                    .inner_margin(Margin::symmetric(6, 2))
                    .fill(p.surface)
                    .corner_radius(6)
                    .stroke((1., p.line))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.;
                            ui.label(theme::icon(Icon::Search, 14., p.muted));
                            let search_id = egui::Id::unique(("explorer-search", self.selected));
                            let search = ui.add(
                                egui::TextEdit::singleline(self.filter_mut())
                                    .id(search_id)
                                    .frame(Frame::NONE)
                                    .desired_width((ui.available_width() - 18.).max(40.))
                                    .hint_text("Buscar objetos…"),
                            );
                            if search.changed()
                                && !self.filter().trim().is_empty()
                                && let Some(c) = self.connection(self.selected)
                                && c.profile.credential_id.is_some()
                                && c.live.is_none()
                                && c.connecting.is_none()
                            {
                                nav = Some(Nav::Connect(c.id));
                            }
                            if !self.filter().is_empty()
                                && ui
                                    .add(
                                        egui::Button::new(theme::icon(Icon::X, 12., p.muted))
                                            .frame(false)
                                            .min_size(vec2(13., 18.)),
                                    )
                                    .clicked()
                            {
                                self.filter_mut().clear();
                            }
                        });
                    });
            });
        ui.add_space(6.);
        ScrollArea::vertical()
            .id_salt("profiles")
            .auto_shrink([false, false])
            .content_margin(Margin::symmetric(6, 0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                if self.connections.is_empty() {
                    ui.add_space(12.);
                    ui.vertical_centered(|ui| {
                        ui.label(theme::icon(Icon::Database, 23., p.muted));
                        ui.add_space(6.);
                        ui.label(
                            RichText::new("Nenhuma conexão")
                                .font(bold(14.))
                                .color(p.text),
                        );
                        ui.add_space(4.);
                        ui.label(
                            RichText::new(
                                "Adicione um banco para explorar\nseus schemas e tabelas.",
                            )
                            .size(13.)
                            .color(p.muted),
                        );
                        ui.add_space(9.);
                        if action(ui, Icon::Plus, "Adicionar conexão", Kind::Plain).clicked() {
                            self.login(None);
                        }
                    });
                }
                for conn in &mut self.connections {
                    let id = conn.id;
                    let accent = conn.profile.accent;
                    let live = conn.live.is_some();
                    let connecting = conn.connecting.is_some();
                    let loading = conn.live.as_ref().is_some_and(|live| live.loading);
                    let (_, resp) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 56. + 3. * profile_line_extra),
                        Sense::click(),
                    );
                    if resp
                        .hover_pos()
                        .is_some_and(|pos| resp.interact_rect.contains(pos))
                    {
                        self.pointer
                            .set_region(resp.interact_rect.shrink(0.5), ui.pixels_per_point());
                    }
                    let arrow_center = paint_profile(
                        ui,
                        conn,
                        &resp,
                        self.selected == Some(id),
                        profile_line_extra,
                    );
                    if resp.clicked() {
                        let arrow_clicked = ui::tree_arrow_clicked(&resp, arrow_center);
                        self.selected = Some(id);
                        if live || connecting {
                            if let Some(tab) =
                                self.tabs.iter_mut().find(|t| Some(t.id) == self.active)
                                && tab.connection.is_none()
                                && !tab.detached
                            {
                                tab.connection = Some(id);
                            }
                            if arrow_clicked && !resp.double_clicked() {
                                conn.open = !conn.open;
                                if !conn.open {
                                    conn.tree.collapse_all();
                                }
                            }
                        } else if arrow_clicked || resp.double_clicked() {
                            nav = Some(Nav::Connect(id));
                        }
                    }
                    resp.context_menu(|ui| {
                        theme::color_profile(ui, accent);
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{} · {}\n{}@{} / {} {}{}",
                                    conn.profile.name,
                                    profile_driver(&conn.profile),
                                    conn.profile.user,
                                    conn.profile.endpoint_label(),
                                    target_kind(&conn.profile),
                                    conn.profile.database,
                                    if loading {
                                        "\nCarregando catálogo…"
                                    } else {
                                        ""
                                    },
                                ))
                                .size(12.)
                                .color(p.muted),
                            )
                            .wrap()
                            .selectable(false),
                        );
                        ui.separator();
                        if !live
                            && !connecting
                            && ui
                                .button(if conn.can_resume() {
                                    "Reconectar"
                                } else {
                                    "Conectar"
                                })
                                .clicked()
                        {
                            nav = Some(Nav::Connect(id));
                            ui.close();
                        }
                        for (name, cmd) in [
                            ("Nova consulta", Nav::New(id)),
                            ("Atualizar catálogo", Nav::Refresh(id)),
                        ] {
                            if ui.button(name).clicked() {
                                nav = Some(cmd);
                                ui.close();
                            }
                        }
                        if connecting {
                            return;
                        }
                        if loading
                            && matches!(
                                conn.profile.engine,
                                database::Engine::Oracle | database::Engine::MySql
                            )
                            && let Some(live) = &mut conn.live
                            && ui.button("Cancelar leitura do catálogo").clicked()
                        {
                            live.cancel_catalog();
                            ui.close();
                        }
                        if ui
                            .button(if conn.profile.engine == database::Engine::MySql {
                                "Abrir workspace em outro banco…"
                            } else {
                                "Abrir workspace em outro schema…"
                            })
                            .clicked()
                        {
                            nav = Some(Nav::Schema(id));
                            ui.close();
                        }
                        if ui.button("Copiar informações da conexão").clicked() {
                            nav = Some(Nav::Object(id, explorer::Action::CopyProfile));
                            ui.close();
                        }
                        if (live || conn.can_resume()) && ui.button("Desconectar").clicked() {
                            nav = Some(Nav::Disconnect(id));
                            ui.close();
                        } else if !live && ui.button("Editar e conectar").clicked() {
                            nav = Some(Nav::Login(id));
                            ui.close();
                        }
                        if conn.profile.credential_id.is_some()
                            && ui.button("Esquecer senha").clicked()
                        {
                            nav = Some(Nav::ForgetPassword(id));
                            ui.close();
                        }
                        if !live && ui.button("Remover perfil").clicked() {
                            nav = Some(Nav::Forget(id));
                            ui.close();
                        }
                    });
                    if conn.open
                        && let Some(live) = &mut conn.live
                    {
                        ui.push_id(id, |ui| {
                            theme::color_profile(ui, accent);
                            if matches!(
                                conn.profile.engine,
                                database::Engine::Oracle | database::Engine::MySql
                            ) {
                                if let Some(progress) = live.catalog_progress() {
                                    ui.ctx().request_repaint_after(
                                        std::time::Duration::from_millis(500),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&progress).size(12.).color(p.muted),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(progress);
                                } else if live.catalog_failed() && ui.link(&retry_hint).clicked() {
                                    nav = Some(Nav::Refresh(id));
                                }
                            }
                            if !live.catalog.loaded(&database::CatalogScope::Roots) {
                                return;
                            }
                            if let Some(action) =
                                conn.tree
                                    .show(ui, &live.info.database, &live.catalog, &conn.filter)
                            {
                                nav = Some(Nav::Object(id, action));
                            } else if let Some(row) = conn.tree.hovered_row() {
                                self.pointer
                                    .set_region(row.shrink(0.5), ui.pixels_per_point());
                            }
                        });
                    }
                    ui.add_space(4.);
                }
            });
        if let Some(nav) = nav {
            match nav {
                Nav::Connect(id) => self.use_profile(id, ChooseAction::Connect),
                Nav::Schema(id) => self.open_schema_profile(id),
                Nav::Login(id) => self.login(Some(id)),
                Nav::New(id) => self.new_tab(None, String::new(), Some(id)),
                Nav::Refresh(id) => self.use_profile(id, ChooseAction::Refresh),
                Nav::Object(id, action) => self.object_action(ui.ctx(), id, action),
                Nav::Disconnect(id) => self.request_disconnect(id),
                Nav::Forget(id) => {
                    if self.tabs.iter().any(|t| {
                        t.connection == Some(id)
                            && (t.design.is_some()
                                || t.grid.dirty()
                                || t.running()
                                || t.controlling_session()
                                || t.compiling_oracle()
                                || t.debug_active())
                    }) {
                        self.notice=Some("Conclua as operações e salve ou reverta as alterações antes de remover o perfil.".into());
                    } else {
                        self.dialog = Some(Dialog::Forget(id));
                    }
                }
                Nav::ForgetPassword(id) => self.dialog = Some(Dialog::ForgetPassword(id)),
            }
        }
    }

    pub(crate) fn object_action(&mut self, ctx: &egui::Context, id: Id, action: explorer::Action) {
        use explorer::Action;
        self.selected = Some(id);
        let Some(action) = self.prepare_action(id, action) else {
            return;
        };
        match action {
            Action::Select => {}
            Action::Admin => self.open_admin(id),
            Action::InvalidObjects => self.open_invalid_objects(id),
            Action::Sessions(pid) => self.open_sessions(Some(id), pid),
            Action::Debug(target) => self.open_debugger(id, target),
            Action::OpenDatabase(name) => self.open_database(id, &name),
            Action::Design(spec) => self.start_design(id, *spec),
            Action::Change(change) => self.start_change(id, change),
            Action::Maintenance { title, sql, object } => self.start_tool(id, title, sql, object),
            Action::Backup => self.open_backup(id, false),
            Action::Restore => self.open_backup(id, true),
            Action::Edit(object) => self.start_edit(id, object),
            Action::OpenScript(object) => self.open_object_script(id, object),
            Action::Inspect { spec, page } => self.open_object(id, spec, page),
            Action::OpenFile => self.open_file(),
            Action::CopyProfile => {
                if let Some(c) = self.connection(Some(id)) {
                    let p = &c.profile;
                    let tls = match p.tls {
                        TlsMode::VerifyFull => "verify-full",
                        TlsMode::Require => "require",
                        TlsMode::Disable => "disable",
                    };
                    ctx.copy_text(format!(
                        "{}\nSistema = {}\nHost = {}\nPorta = {}\n{} = {}\nUsuário = {}\nTLS = {tls}",
                        p.name, profile_driver(p), p.host, if p.named_sql_server(){"SQL Server Browser".into()}else{p.port.to_string()}, target_kind(p), p.database, p.user
                    ));
                }
            }
            Action::Refresh => self.refresh(id),
            Action::Copy(text) => ctx.copy_text(text),
            Action::Filter(text) => {
                *self.filter_mut() = text;
                ctx.memory_mut(|m| {
                    m.request_focus(egui::Id::unique(("explorer-search", self.selected)))
                });
            }
            Action::Editor { title, sql, ddl } => {
                self.new_tab((!sql.is_empty()).then_some(title), sql, Some(id));
                let tab = self.tab_mut().unwrap();
                tab.mark_generated();
                tab.refresh_after_success = ddl;
            }
            Action::Query { title, sql } => {
                self.new_tab(Some(title), sql, Some(id));
                self.tab_mut().unwrap().mark_generated();
                // Explorer previews are single queries and keep the normal paging safeguards.
                self.execute(false);
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.as_ref() else {
            return;
        };
        let (title, message, confirm) = match dialog {
            Dialog::SqlWorkbench(_) => {
                self.sql_workbench(ctx);
                return;
            }
            Dialog::Comparison(_) => {
                self.compare_dialog(ctx);
                return;
            }
            Dialog::Fleet => {
                self.fleet_dialog(ctx);
                return;
            }
            Dialog::RowReview(_) => {
                self.row_dialog(ctx);
                return;
            }
            Dialog::CheckChange(_) => {
                self.change_dialog(ctx);
                return;
            }
            Dialog::ReviewDesign(..) => {
                self.review_design(ctx);
                return;
            }
            Dialog::Setup(_) => {
                self.setup_dialog(ctx);
                return;
            }
            Dialog::Keymap(_) => {
                self.shortcut_dialog(ctx);
                return;
            }
            Dialog::Settings { .. } => {
                self.settings_dialog(ctx);
                return;
            }
            Dialog::Fonts(..) => {
                self.font_dialog(ctx);
                return;
            }
            Dialog::Parameters(_) => {
                self.parameter_dialog(ctx);
                return;
            }
            Dialog::Export(_) => {
                self.export_dialog(ctx);
                return;
            }
            Dialog::Transfer(_) => {
                self.transfer_dialog(ctx);
                return;
            }
            Dialog::ResolveTransaction(id) | Dialog::ConfirmTransaction(id, _) => {
                let id = *id;
                let requested = match dialog {
                    Dialog::ConfirmTransaction(_, request) => Some(*request),
                    _ => None,
                };
                let Some(c) = self.connection(Some(id)).filter(|c| c.live.is_some()) else {
                    self.dialog = None;
                    return;
                };
                let state = &c.live.as_ref().unwrap().activity;
                let profile = &c.profile;
                let mut choice = None;
                let modal = ui::dialog(
                    ctx,
                    egui::Id::unique(("transaction-confirm", id)),
                    510.,
                    |ui| {
                        theme::color_profile(ui, profile.accent);
                        let title = match requested {
                            Some(TxRequest::Commit) => "Confirmar a transação?",
                            Some(TxRequest::Rollback) => "Reverter a transação?",
                            _ => state.label(),
                        };
                        ui.label(RichText::new(title).font(bold(20.)));
                        if profile.production {
                            ui.colored_label(palette(ui).danger, "PRODUÇÃO");
                        }
                        ui.label(
                            RichText::new(format!("{} · Sessão {}", profile.name, state.number))
                                .strong(),
                        );
                        ui.label(format!(
                            "{}@{} / {}",
                            profile.user,
                            profile.endpoint_label(),
                            profile.database
                        ));
                        ui.label("A decisão vale para todas as abas desta conexão, inclusive as que já foram fechadas.");
                        if state.transaction == Transaction::Aborted {
                            ui.label("A transação falhou. Volte ao editor para recuperar um ponto de salvamento ou reverta a transação inteira.");
                        }
                        if requested == Some(TxRequest::Rollback) {
                            ui.label("Após reverter, atualize o catálogo e recarregue os dados exibidos.");
                        }
                        ScrollArea::vertical().max_height(100.).show(ui, |ui| {
                            for tab in self.tabs.iter().filter(|t| state.tabs.contains(&t.id)) {
                                ui.label(format!("• {}", tab.display_name()));
                            }
                        });
                        ui.separator();
                        ui.horizontal(|ui| {
                            if action(ui, Icon::X, "Voltar", Kind::Plain).clicked() {
                                ui.close();
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if state.transaction.allows(TxRequest::Commit)
                                    && requested != Some(TxRequest::Rollback)
                                    && action(ui, Icon::Check, "Confirmar (COMMIT)", Kind::Primary)
                                        .clicked()
                                {
                                    choice = Some(TxRequest::Commit);
                                }
                                if state.transaction.allows(TxRequest::Rollback)
                                    && requested != Some(TxRequest::Commit)
                                    && action(ui, Icon::AlertTriangle, "Reverter", Kind::Danger)
                                        .clicked()
                                {
                                    choice = Some(TxRequest::Rollback);
                                }
                            });
                        });
                    },
                );
                if let Some(request) = choice {
                    self.resolve_transaction(id, request);
                } else if modal.should_close() {
                    self.dialog = None;
                }
                return;
            }
            Dialog::SavingWorkspace(_) => {
                let stopping = self.tabs.iter().any(Tab::debug_active);
                let modal = ui::dialog(ctx, egui::Id::unique("workspace-close"), 310., |ui| {
                    ui.horizontal(|ui| {
                        ui::busy(ui);
                        ui.label(if stopping {
                            "Encerrando a depuração…"
                        } else {
                            "Salvando a área de trabalho…"
                        });
                    });
                    if stopping && action(ui, Icon::X, "Voltar à IDE", Kind::Plain).clicked() {
                        ui.close();
                    }
                });
                if stopping && modal.should_close() {
                    self.dialog = None;
                }
                return;
            }
            Dialog::CheckingExit(_) => {
                let resolving = self.connections.iter().any(|c| {
                    c.live.as_ref().is_some_and(|l| {
                        matches!(
                            l.activity.pending,
                            Some(TxRequest::Commit | TxRequest::Rollback)
                        )
                    })
                });
                let modal = ui::dialog(ctx, egui::Id::unique("checking-exit"), 360., |ui| {
                    ui.horizontal(|ui| {
                        ui::busy(ui);
                        ui.label(if resolving {
                            "Aguardando o banco…"
                        } else {
                            "Verificando transações abertas…"
                        });
                        if action(ui, Icon::X, "Cancelar saída", Kind::Plain).clicked() {
                            ui.close();
                        }
                    });
                });
                if modal.should_close() {
                    self.dialog = None;
                }
                return;
            }
            Dialog::ConfirmWrite {
                origin,
                connection,
                sql,
                warning,
                script,
                ..
            } => {
                let Some(c) = self.connection(Some(*connection)) else {
                    self.dialog = None;
                    return;
                };
                if let Some(origin) = origin
                    && c.live
                        .as_ref()
                        .is_none_or(|live| !origin.same_session(&live.info.context))
                {
                    self.dialog = None;
                    self.notice = Some(
                        "A sessão mudou durante a revisão. Confira o destino e execute novamente."
                            .into(),
                    );
                    return;
                }
                let p = &c.profile;
                let mut run = false;
                let modal = ui::dialog(ctx, egui::Id::unique("confirm-write"), 560., |ui| {
                    theme::color_profile(ui, p.accent);
                    let scope = if *script {
                        "Executar a aba inteira?"
                    } else {
                        "Executar este SQL?"
                    };
                    ui.label(RichText::new(scope).font(bold(20.)));
                    if p.production {
                        ui.colored_label(palette(ui).danger, "PRODUÇÃO");
                    }
                    ui.label(*warning);
                    self.review_context(ui, c);
                    ScrollArea::vertical()
                        .max_height((ui::dialog_body_height(ctx) - 70.).clamp(64., 320.))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{}  ·  {}@{}:{} / {}  ·  Autocommit {}",
                                    p.name,
                                    p.user,
                                    p.host,
                                    p.port,
                                    p.database,
                                    if p.autocommit { "ligado" } else { "desligado" }
                                ))
                                .strong(),
                            );
                            ui.add(egui::Label::new(RichText::new(sql).monospace()).wrap());
                        });
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        run = action(ui, Icon::AlertTriangle, "Confirmar execução", Kind::Danger)
                            .clicked();
                        if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                            ui.close();
                        }
                    });
                });
                if run {
                    if let Some(Dialog::ConfirmWrite {
                        tab,
                        connection,
                        sql,
                        script,
                        ..
                    }) = self.dialog.take()
                    {
                        self.execute_checked(script, Some((tab, connection, &sql)));
                    }
                } else if modal.should_close() {
                    self.dialog = None;
                }
                return;
            }
            Dialog::Choose(action) => {
                let action = *action;
                let mut chosen = None;
                let modal = ui::dialog(ctx, egui::Id::unique("choose-profile"), 480., |ui| {
                    ui.label(RichText::new("Escolher conexão").font(bold(20.)));
                    ScrollArea::vertical()
                        .max_height(ui::dialog_body_height(ctx).min(380.))
                        .show(ui, |ui| {
                            for c in &self.connections {
                                let p = &c.profile;
                                let colors =
                                    theme::Palette::for_profile(ui.visuals().dark_mode, p.accent);
                                let address = format!(
                                    "{} · {}@{}:{} / {} {}",
                                    profile_driver(p),
                                    p.user,
                                    p.host,
                                    p.port,
                                    target_kind(p),
                                    p.database
                                );
                                if ui
                                    .add(
                                        egui::Button::new("")
                                            .left_text(
                                                RichText::new(format!("{}\n{address}", p.name))
                                                    .color(colors.accent),
                                            )
                                            .min_size(vec2(ui.available_width(), 46.))
                                            .wrap(),
                                    )
                                    .clicked()
                                {
                                    chosen = Some(c.id);
                                }
                            }
                        });
                    ui.separator();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui::action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                            ui.close();
                        }
                    });
                });
                if let Some(id) = chosen {
                    self.dialog = None;
                    self.use_profile(id, action);
                } else if modal.should_close() {
                    self.dialog = None;
                }
                return;
            }
            Dialog::DataPump(_) => {
                self.show_pump(ctx);
                return;
            }
            Dialog::Backup(_) => {
                self.show_backup(ctx);
                return;
            }
            Dialog::SqlServerBackup(_) => {
                self.show_sql_server_backup(ctx);
                return;
            }
            Dialog::MysqlBackup(_) => {
                self.show_mysql_backup(ctx);
                return;
            }
            Dialog::Login(_) => {
                self.poll_login(ctx);
                return;
            }
            Dialog::Discard(_) => (
                "Fechar aba?",
                "As edições pendentes de dados ou estruturas nesta aba serão descartadas.",
                "Descartar",
            ),
            Dialog::StopDebug(id) => (
                "Encerrar a depuração?",
                if self
                    .tabs
                    .iter()
                    .any(|tab| tab.id == *id && tab.has_unsaved_database_changes())
                {
                    "O DBear vai interromper a depuração e fechar a aba, descartando as edições pendentes de dados ou estruturas. Uma chamada externa pertence à aplicação que a iniciou. Alterações já confirmadas serão mantidas."
                } else {
                    "O DBear vai interromper a depuração e fechar a aba. Uma chamada externa pertence à aplicação que a iniciou. Alterações já confirmadas serão mantidas."
                },
                "Parar e fechar",
            ),
            Dialog::RenameTab { .. } => {
                self.tab_rename_dialog(ctx);
                return;
            }
            Dialog::CloseAllTabs(warning) => (
                if self.tabs.iter().any(|tab| tab.pinned) {
                    "Fechar abas não fixadas?"
                } else {
                    "Fechar todas as abas?"
                },
                *warning,
                "Fechar abas",
            ),
            Dialog::Disconnect(_) => (
                "Desconectar do banco?",
                "O DBear encerrará as depurações, descartará a senha temporária e reverterá as transações ainda abertas nesta conexão. Os scripts permanecerão abertos.",
                "Desconectar",
            ),
            Dialog::Forgetting => {
                ui::dialog(ctx, egui::Id::unique("forget"), 320., |ui| {
                    ui.horizontal(|ui| {
                        ui::busy(ui);
                        ui.label("Atualizando perfil…");
                    });
                });
                return;
            }
            Dialog::ForgetPassword(_) => (
                "Esquecer senha?",
                "A senha deste perfil será removida do cofre de senhas do sistema. O perfil será mantido.",
                "Esquecer senha",
            ),
            Dialog::Forget(_) => (
                "Remover perfil?",
                "O perfil local e a senha salva serão removidos. As abas vinculadas ficarão sem conexão.",
                "Remover",
            ),
            Dialog::Exit => (
                "Sair do DBear?",
                "Há alterações pendentes ou operações em execução. Sair reverte as transações abertas e descarta edições da grade e do designer. Operações em andamento não serão retomadas.",
                "Sair",
            ),
            Dialog::ExitTransaction(message) => {
                ("Encerrar as sessões?", message.as_str(), "Sair mesmo assim")
            }
            Dialog::ExitWithoutSaving(message) => (
                "Sair sem salvar a área de trabalho?",
                message.as_str(),
                "Sair sem salvar",
            ),
            Dialog::GettingStarted => {
                return self.help_dialog(ctx, "Primeiros passos", help_dialog::getting_started);
            }
            Dialog::About => return self.help_dialog(ctx, "Sobre o DBear", help_dialog::about),
            Dialog::Credits => return self.help_dialog(ctx, "Créditos", help_dialog::credits),
        };
        let connection = match dialog {
            Dialog::Disconnect(id) | Dialog::Forget(id) | Dialog::ForgetPassword(id) => Some(*id),
            Dialog::Discard(id) | Dialog::StopDebug(id) => self
                .tabs
                .iter()
                .find(|tab| tab.id == *id)
                .and_then(|tab| tab.connection),
            _ => None,
        };
        let accent = self.profile_accent(connection);
        let mut accept = false;
        let modal = ui::dialog(ctx, egui::Id::unique("confirm"), 460., |ui| {
            theme::color_profile(ui, accent);
            ui.label(RichText::new(title).font(bold(20.)));
            ui.label(message);
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                accept = action(ui, Icon::AlertTriangle, confirm, Kind::Danger).clicked();
                if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                    ui.close();
                }
            });
        });
        if accept {
            match self.dialog.take().unwrap() {
                Dialog::Discard(id) | Dialog::StopDebug(id) => self.close_tab(id, true),
                Dialog::CloseAllTabs(_) => self.close_all_tabs(true),
                Dialog::Disconnect(id) => {
                    if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                        c.disconnect(&mut self.tabs);
                    }
                }
                Dialog::ForgetPassword(id) => self.begin_forget(id, false),
                Dialog::Forget(id) => self.begin_forget(id, true),
                Dialog::Exit | Dialog::ExitTransaction(_) => {
                    if self.save_before_exit() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
                Dialog::ExitWithoutSaving(_) => {
                    self.exit = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                _ => {}
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }
}

pub fn short(s: &str, limit: usize) -> String {
    if s.len() > limit && s.chars().nth(limit).is_some() {
        format!(
            "{}…",
            s.chars().take(limit.saturating_sub(1)).collect::<String>()
        )
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput, Rect, Shape};

    #[test]
    fn macos_quit_requests_normal_close_and_preserves_other_commands() {
        let key = |modifiers| Event::Key {
            key: Key::Q,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
        let keep = vec![
            Event::Copy,
            Event::Cut,
            Event::Paste("SQL".into()),
            key(Modifiers::CTRL),
            key(cmd | Modifiers::SHIFT),
        ];
        let mut input = RawInput {
            events: keep.clone(),
            ..Default::default()
        };
        route_macos_quit(&mut input);
        assert!(!input.viewport().close_requested());
        input.events.push(key(cmd));
        route_macos_quit(&mut input);
        assert!(input.viewport().close_requested());
        assert_eq!(input.events, keep);
    }

    #[test]
    fn hover_region_excludes_nested_buttons_and_their_hit_radius() {
        let ctx = egui::Context::default();
        let tab = Rect::from_min_size(egui::pos2(20., 20.), vec2(180., 32.));
        let close = Rect::from_min_size(egui::pos2(174., 20.), vec2(22., 32.));
        let region = |x| {
            let mut area = None;
            ctx.run_ui(
                RawInput {
                    events: vec![Event::PointerMoved(egui::pos2(x, 36.))],
                    ..Default::default()
                },
                |ui| {
                    ui.interact(tab, ui.make_persistent_id("tab"), Sense::click());
                    ui.interact(close, ui.make_persistent_id("close"), Sense::click());
                    area = hover_area(&ctx);
                },
            )
            .drop_without_applying_deltas();
            let Some(r) = area else {
                panic!("missing hover region");
            };
            r
        };
        let body = region(70.);
        assert!(body.contains(tab.center()));
        assert!(!body.contains(close.center()));
        assert!(!body.contains(egui::pos2(close.left() - 1., 36.)));
        assert!(!region(tab.right() + 1.).contains(egui::pos2(260., 36.)));
        assert!(region(close.center().x).contains(close.center()));
    }

    fn tab_focus_frame(app: &mut App, events: Vec<Event>) -> egui::FullOutput {
        app.ctx.clone().run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800., 550.))),
                events,
                ..Default::default()
            },
            |ui| app.window_ui(ui),
        )
    }

    fn click_tab_focus_label(app: &mut App, label: &str) {
        let output = tab_focus_frame(app, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text().lines().next() == Some(label) => {
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    shape.clip_rect.contains_rect(rect).then_some(rect.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Rótulo não encontrado: {label}"));
        output.drop_without_applying_deltas();
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        tab_focus_frame(app, events).drop_without_applying_deltas();
    }

    #[test]
    fn window_title_and_menus_share_one_row() {
        for fonts in [
            settings::FontPreferences::default(),
            settings::FontPreferences {
                general: settings::FontChoice::JetBrainsMono,
                general_style: settings::FontStyle {
                    size: Some(settings::FontStyle::MAX_SIZE),
                    ..Default::default()
                },
                ..Default::default()
            },
        ] {
            let mut app = App::new(
                &egui::Context::default(),
                Ok(settings::Settings {
                    fonts,
                    ..Default::default()
                }),
            );
            let output = tab_focus_frame(&mut app, vec![]);
            let label_rect = |label| {
                output.shapes.iter().find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        let rect = Rect::from_min_size(text.pos, text.galley.size());
                        shape.clip_rect.contains_rect(rect).then_some(rect)
                    }
                    _ => None,
                })
            };
            let title = label_rect("DBear");
            let menus = ["Arquivo", "Exibir", "Consulta", "Preferências", "Ajuda"].map(label_rect);
            output.drop_without_applying_deltas();
            let mut previous = title.expect("Título visível");
            if let Some(size) = fonts.general_style.size {
                assert!(previous.height() >= f32::from(size));
            }
            let title_y = previous.center().y;
            for (label, rect) in ["Arquivo", "Exibir", "Consulta", "Preferências", "Ajuda"]
                .into_iter()
                .zip(menus)
            {
                let menu = rect.unwrap_or_else(|| panic!("Menu cortado: {label}"));
                assert!(
                    (menu.center().y - title_y).abs() <= 1.,
                    "Menu fora da barra: {label}"
                );
                assert!(menu.left() > previous.right(), "Menus sobrepostos: {label}");
                previous = menu;
            }
            assert!(previous.right() <= 800. - 3. * 36. - 4.);
        }
    }

    #[test]
    fn help_opens_the_guide_about_and_credits() {
        let mut app = App::new(&egui::Context::default(), Ok(Default::default()));
        let visible = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().any(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => shape
                    .clip_rect
                    .contains_rect(Rect::from_min_size(text.pos, text.galley.size())),
                _ => false,
            })
        };
        tab_focus_frame(&mut app, vec![]).drop_without_applying_deltas();
        click_tab_focus_label(&mut app, "Ajuda");
        let output = tab_focus_frame(&mut app, vec![]);
        for label in ["Primeiros passos", "Sobre o DBear", "Créditos"] {
            assert!(visible(&output, label), "Item de Ajuda ausente: {label}");
        }
        assert!(!visible(&output, "Atalhos de teclado") && !visible(&output, "Renderização"));
        assert!(app.pointer.area.get().is_none());
        output.drop_without_applying_deltas();

        click_tab_focus_label(&mut app, "Primeiros passos");
        assert!(matches!(app.dialog, Some(Dialog::GettingStarted)));
        tab_focus_frame(&mut app, vec![]).drop_without_applying_deltas();
        click_tab_focus_label(&mut app, "Fechar");
        assert!(app.dialog.is_none());

        click_tab_focus_label(&mut app, "Ajuda");
        click_tab_focus_label(&mut app, "Sobre o DBear");
        assert!(matches!(app.dialog, Some(Dialog::About)));
        let output = tab_focus_frame(&mut app, vec![]);
        let version = option_env!("DBEAR_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
        for label in [
            &format!("Versão {version}"),
            "Rust, egui e winit",
            "PostgreSQL",
            "Oracle Database",
            "MySQL",
            "O modo Oracle Legado (OCI) requer um Oracle Client compatível.",
            "dbear.atentor.com",
            "atentor.com",
        ] {
            assert!(
                visible(&output, label),
                "Informação de Sobre ausente: {label}"
            );
        }
        output.drop_without_applying_deltas();
        click_tab_focus_label(&mut app, "Fechar");
        assert!(app.dialog.is_none());

        click_tab_focus_label(&mut app, "Ajuda");
        click_tab_focus_label(&mut app, "Créditos");
        assert!(matches!(app.dialog, Some(Dialog::Credits)));
        let output = tab_focus_frame(&mut app, vec![]);
        for label in [
            "egui e winit",
            "tokio-postgres",
            "rust-mysql-simple",
            "rust-oracledb, rust-oracle e ODPI-C",
            "Lucide e Feather",
            "JetBrains Mono e JetBrains Mono NL",
            "Avisos de terceiros",
            "Licença do driver Oracle nativo",
            "Licença do componente RustCrypto DES",
        ] {
            assert!(visible(&output, label), "Crédito ausente: {label}");
        }
        output.drop_without_applying_deltas();
        click_tab_focus_label(&mut app, "Fechar");
        assert!(app.dialog.is_none());
    }

    #[test]
    fn file_menu_hit_starts_at_its_edge_at_fractional_scale() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.5);
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        let output = tab_focus_frame(&mut app, vec![]);
        let label = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == "Arquivo" => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            })
            .expect("file menu label");
        output.drop_without_applying_deltas();
        let mut hit = |pos| {
            tab_focus_frame(&mut app, vec![Event::PointerMoved(pos)])
                .drop_without_applying_deltas();
            ctx.viewport(|v| v.hits.click)
        };
        let menu = hit(label).expect("file menu");
        let edge = menu.interact_rect.left_center();
        assert_ne!(hit(edge - vec2(1., 0.)).map(|w| w.id), Some(menu.id));
        assert_eq!(hit(edge + vec2(1., 0.)).map(|w| w.id), Some(menu.id));
    }

    #[test]
    fn new_query_from_the_file_menu_accepts_typing_immediately() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        click_tab_focus_label(&mut app, "Arquivo");
        click_tab_focus_label(&mut app, "Nova consulta");
        tab_focus_frame(&mut app, vec![Event::Text("select 1".into())])
            .drop_without_applying_deltas();
        assert_eq!(app.tab().unwrap().editor.text, "select 1");
    }

    #[test]
    fn new_query_accepts_typing_after_the_connection_chooser() {
        let profile = "Servidor selecionável";
        for choose in [false, true] {
            let mut app = App::new(
                &egui::Context::default(),
                Ok(settings::Settings {
                    profiles: vec![database::Profile {
                        name: profile.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
            );
            app.sidebar = false;
            app.connections[0].connecting =
                Some(crate::provider::Session::with_catalog(Default::default()));
            app.poll();
            app.new_tab(None, String::new(), None);
            tab_focus_frame(&mut app, vec![]).drop_without_applying_deltas();
            assert!(matches!(
                app.dialog,
                Some(Dialog::Choose(ChooseAction::Tab))
            ));
            if choose {
                click_tab_focus_label(&mut app, profile);
            } else {
                tab_focus_frame(
                    &mut app,
                    vec![Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                )
                .drop_without_applying_deltas();
            }
            assert!(app.dialog.is_none());
            assert_eq!(app.tab().unwrap().connection, choose.then_some(0));
            tab_focus_frame(&mut app, vec![Event::Text("select 1".into())])
                .drop_without_applying_deltas();
            assert_eq!(
                app.tab().unwrap().editor.text,
                "select 1",
                "choose={choose}"
            );
        }
    }

    #[test]
    fn exit_protects_pending_work_and_retries_failed_draft_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.dat");
        let file = settings::WorkspaceFile::at(path.clone());
        let mut app = App::new(&egui::Context::default(), Ok(settings::Settings::default()));
        app.resume_workspace(recovery::Workspace::open(file.clone()));
        app.new_tab(None, String::new(), None);
        app.tab_mut().unwrap().output = Output::Waiting {
            sql: "select 1".into(),
            script: false,
        };
        assert!(!app.request_exit());
        assert!(matches!(app.dialog.take(), Some(Dialog::Exit)));
        app.tab_mut().unwrap().output = Output::Idle;
        app.tab_mut().unwrap().editor.text = "SELECT 2;".into();
        // Block replacement without changing permissions on the user's machine.
        std::fs::create_dir(&path).unwrap();
        assert!(!app.request_exit());
        app.wait_for_exit_save();
        assert!(matches!(
            app.dialog.take(),
            Some(Dialog::ExitWithoutSaving(_))
        ));
        assert!(!app.exit && app.tab().unwrap().dirty());
        std::fs::remove_dir(&path).unwrap();
        app.request_exit();
        app.wait_for_exit_save();
        assert!(app.exit);
        drop(app);
        let mut again = App::new(&egui::Context::default(), Ok(settings::Settings::default()));
        again.resume_workspace(recovery::Workspace::open(file));
        assert_eq!(again.tab().unwrap().editor.text, "SELECT 2;");
    }

    #[test]
    fn editor_find_and_grid_filter_share_ctrl_f_by_focus() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        app.new_tab(None, "select 42".into(), None);
        app.tab_mut().unwrap().output = Output::Finished(database::QueryResult {
            sets: vec![database::ResultSet {
                columns: vec!["valor".into()],
                rows: vec![vec![Some("42".into())]],
                ..Default::default()
            }],
            ..Default::default()
        });
        let frame = |app: &mut App, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
            .drop_without_applying_deltas();
        };
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND | Modifiers::CTRL,
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![key(Key::F)]);
        assert!(app.tab().unwrap().editor.tools_focused(&ctx));
        frame(&mut app, vec![Event::Text("42".into())]);
        assert_eq!(app.tab().unwrap().editor.current_sql(), "42");
        let input = ctx.memory(|m| m.focused().unwrap());
        ctx.memory_mut(|m| m.surrender_focus(input));
        frame(&mut app, vec![key(Key::F)]);
        assert!(!app.tab().unwrap().editor.has_focus(&ctx));
        assert!(ctx.memory(|m| m.focused().is_some()));
    }

    #[test]
    fn production_marker_and_transaction_controls_fit_the_small_window() {
        let ctx = egui::Context::default();
        let profile = database::Profile {
            name: "Servidor principal".into(),
            production: true,
            ..Default::default()
        };
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![profile],
                ..Default::default()
            }),
        );
        app.connections[0].connecting =
            Some(crate::provider::Session::with_catalog(Default::default()));
        app.poll();
        app.new_tab(None, "SELECT 1".into(), Some(0));
        app.sidebar = false;
        let screen = Rect::from_min_size(Default::default(), vec2(800., 550.));
        let frame = |app: &mut App| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        for state in [Transaction::Open, Transaction::Aborted] {
            app.connections[0]
                .live
                .as_mut()
                .unwrap()
                .activity
                .transaction = state;
            app.dialog = Some(Dialog::ResolveTransaction(0));
            frame(&mut app).drop_without_applying_deltas();
            let output = frame(&mut app);
            let visible = |label: &str, bottom: bool| {
                output.shapes.iter().any(|shape| {
                    if let Shape::Text(t) = &shape.shape
                        && t.galley.text() == label
                        && (!bottom || t.pos.y > 520.)
                    {
                        let rect = Rect::from_min_size(t.pos, t.galley.size());
                        return screen.contains_rect(rect)
                            && shape.clip_rect.expand(1.).contains_rect(rect);
                    }
                    false
                })
            };
            assert!(visible("PRODUÇÃO", true));
            assert!(!visible("Commit", true));
            assert!(!visible("Rollback", true));
            assert!(visible("Reverter", false));
            assert!(visible("Voltar", false));
            assert_eq!(
                visible("Confirmar (COMMIT)", false),
                state == Transaction::Open
            );
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn profile_details_only_appear_in_the_context_menu() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![database::Profile {
                    name: "Relatórios".into(),
                    user: "leitor".into(),
                    host: "host.example".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        app.settings_writer = None;
        app.new_tab(None, String::new(), Some(0));
        let pos = egui::pos2(110., 100.);
        let frame = |app: &mut App, time, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 600.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        let has_details = |out: &egui::FullOutput| {
            out.shapes.iter().any(|s| {
                matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("leitor@host.example"))
            })
        };
        frame(&mut app, 0., vec![]).drop_without_applying_deltas();
        frame(&mut app, 0.1, vec![Event::PointerMoved(pos)]).drop_without_applying_deltas();
        for time in [0.2, 1., 1.1, 2.] {
            let out = frame(&mut app, time, vec![]);
            assert!(!has_details(&out));
            out.drop_without_applying_deltas();
        }
        let click = [true, false]
            .map(|pressed| Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            })
            .to_vec();
        frame(&mut app, 2.1, click).drop_without_applying_deltas();
        let menu = frame(&mut app, 2.2, vec![]);
        assert!(has_details(&menu));
        assert!(app.pointer.area.get().is_none());
        menu.drop_without_applying_deltas();
    }

    #[test]
    fn explorer_shows_profile_database_and_endpoint_without_action_row() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![
                    database::Profile {
                        name: "Relatórios".into(),
                        database: "analytics".into(),
                        host: "api.relatorios.example.org".into(),
                        port: 7777,
                        ..Default::default()
                    },
                    database::Profile {
                        name: "Perfil offline".into(),
                        read_only: true,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
        );
        app.sidebar = true;
        // Segoe UI also fits this endpoint in a narrower Explorer. Exercise
        // the stock width on desktops that use the bundled proportional font.
        #[cfg(windows)]
        {
            app.layout.explorer_width = 284.;
        }
        app.connections[0].connecting =
            Some(crate::provider::Session::with_catalog(database::Catalog {
                default_schema: "vendas".into(),
                ..Default::default()
            }));
        app.poll();
        app.connections[0].open = true;
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 600.))),
                ..Default::default()
            },
            |ui| app.shell(ui),
        );
        output.textures_delta.clear();
        let line = |label| {
            output
                .shapes
                .iter()
                .find_map(|shape| {
                    let Shape::Text(text) = &shape.shape else {
                        return None;
                    };
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    if text.galley.text() == label {
                        assert!(
                            !text.galley.elided && shape.clip_rect.contains_rect(rect),
                            "Linha {label:?} cortada (retângulo {rect:?}, recorte {:?}).",
                            shape.clip_rect
                        );
                        Some(rect)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| panic!("Linha da conexão fora do Explorador: {label}"))
        };
        let name = line("Relatórios");
        let database = line(" @ analytics · Schema vendas");
        let endpoint = line("PostgreSQL · api.relatorios.example.org:7777");
        assert!(database.left() < name.left());
        assert_eq!(database.left(), endpoint.left());
        assert!(name.bottom() <= database.top());
        assert!(database.bottom() <= endpoint.top());
        let offline_name = line("Perfil offline");
        let lock = char::from(Icon::Lock).to_string();
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(text) if text.galley.text() == lock
                && text.pos.x > offline_name.right()
                && (offline_name.top()..=offline_name.bottom()).contains(&text.pos.y))
        }));
        for (row, color) in [
            (name, egui::Color32::from_rgb(34, 153, 78)),
            (offline_name, egui::Color32::from_gray(128)),
        ] {
            let dot = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Circle(dot)
                    if (row.top()..=row.bottom()).contains(&dot.center.y)
                        && dot.center.x < app.layout.explorer_width =>
                {
                    Some(dot)
                }
                _ => None,
            });
            let dot = dot.unwrap_or_else(|| panic!("Indicador ausente na linha {row:?}"));
            assert_eq!((dot.fill, dot.radius), (color, 4.5));
        }
        assert!(!output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "Consulta")
        }));
    }

    #[test]
    fn actions_and_tabs_share_the_space_beside_the_explorer() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        let screen = Rect::from_min_size(Default::default(), vec2(1100., 600.));
        for sidebar in [true, false] {
            app.sidebar = sidebar;
            let mut frame = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| app.shell(ui),
            );
            frame.textures_delta.clear();
            let rects: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Rect(r) => Some(r.rect),
                    _ => None,
                })
                .collect();
            let left = if sidebar {
                app.layout.explorer_width
            } else {
                0.
            };
            for (top, bottom) in [
                (0., MAIN_ACTIONS_HEIGHT),
                (
                    MAIN_ACTIONS_HEIGHT,
                    MAIN_ACTIONS_HEIGHT + WORKSPACE_BAR_HEIGHT,
                ),
            ] {
                assert!(rects.iter().any(|rect| {
                    rect.min == egui::pos2(left, top)
                        && rect.right() == screen.right()
                        && (rect.bottom() - bottom).abs() <= 1.
                }));
            }
            if sidebar {
                assert!(rects.iter().any(|rect| {
                    rect.min == screen.min
                        && (rect.right() - left).abs() <= 1.
                        && rect.bottom() > 2. * WORKSPACE_BAR_HEIGHT
                }));
            }
            frame.drop_without_applying_deltas();
        }
    }

    #[test]
    fn connection_buttons_fit_in_the_explorer_header() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![database::Profile::default()],
                ..Default::default()
            }),
        );
        app.selected = Some(0);
        app.layout.explorer_width = 196.;
        app.new_tab(None, String::new(), Some(0));

        for (sidebar, read_only) in [(true, false), (true, true), (false, true)] {
            app.sidebar = sidebar;
            app.connections[0].profile.read_only = read_only;
            let frame = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
                    ..Default::default()
                },
                |ui| app.shell(ui),
            );
            let buttons = |icon: Icon| {
                let label = char::from(icon).to_string();
                frame.shapes.iter().filter_map(move |s| {
                    let Shape::Text(text) = &s.shape else {
                        return None;
                    };
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    (rect.center().y < 34. && text.galley.text() == label).then_some(rect)
                })
            };
            if sidebar {
                let [lock] = buttons(Icon::Lock).collect::<Vec<_>>()[..] else {
                    panic!("Esperava um botão de modo somente leitura");
                };
                let [new] = buttons(Icon::DatabasePlus).collect::<Vec<_>>()[..] else {
                    panic!("Esperava um botão de nova conexão");
                };
                let [connect] = buttons(Icon::Plug).collect::<Vec<_>>()[..] else {
                    panic!("Esperava um botão de conexão");
                };
                let refresh = buttons(Icon::RefreshCw)
                    .find(|rect| rect.right() < app.layout.explorer_width)
                    .unwrap();
                assert!(lock.left() > 0. && lock.right() < new.left());
                assert!(new.right() < connect.left() && connect.right() < refresh.left());
            } else {
                assert!(buttons(Icon::Lock).next().is_none());
                assert!(buttons(Icon::DatabasePlus).next().is_none());
                assert!(buttons(Icon::Plug).next().is_none());
            }
            frame.drop_without_applying_deltas();
        }
    }

    #[test]
    fn tab_and_toolbar_use_the_owner_color_when_another_profile_is_selected() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let mut app = App::new(
                &ctx,
                Ok(settings::Settings {
                    profiles: ["Desenvolvimento", "Homologação"]
                        .map(|name| database::Profile {
                            name: name.into(),
                            ..Default::default()
                        })
                        .into(),
                    dark,
                    ..Default::default()
                }),
            );
            app.add_tab("Consulta".into(), String::new(), Some(0), None);
            let first = app.active;
            app.add_tab("Consulta".into(), String::new(), Some(1), None);
            let second = app.active;

            for (tab, owner, selected) in [(first, 0, 1), (second, 1, 0)] {
                app.activate(tab);
                app.selected = Some(selected);
                let owner = theme::Palette::for_profile(dark, app.profile_accent(Some(owner)));
                let sidebar = theme::Palette::for_profile(dark, app.profile_accent(app.selected));
                let mut profile_height = 56.;
                let frame = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Default::default(),
                            vec2(1100., 600.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        profile_height += 3. * (ui::text_line_height(ui, bold(13.)) - 18.).max(0.);
                        app.shell(ui);
                    },
                );
                let painted = |color, height, bottom| {
                    frame.shapes.iter().any(|s| {
                        matches!(&s.shape, Shape::Rect(r) if r.fill == color
                            && r.rect.height() == height && r.rect.bottom() <= bottom)
                    })
                };
                let tabs_bottom = MAIN_ACTIONS_HEIGHT + WORKSPACE_BAR_HEIGHT;
                assert!(painted(owner.accent, 1., tabs_bottom));
                assert!(painted(
                    owner.primary,
                    ui::ACTION_HEIGHT,
                    WORKSPACE_BAR_HEIGHT
                ));
                assert!(painted(sidebar.tint, profile_height, 600.));
                assert!(!painted(sidebar.accent, 1., tabs_bottom));
                frame.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn transaction_toolbar_highlights_the_actions_available_for_each_state() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![database::Profile {
                    autocommit: false,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        app.sidebar = false;
        app.connections[0].connecting =
            Some(crate::provider::Session::with_catalog(Default::default()));
        app.poll();
        app.new_tab(None, String::new(), Some(0));

        for (state, commit, rollback) in [
            (Transaction::Idle, false, false),
            (Transaction::Open, true, true),
            (Transaction::Aborted, false, true),
        ] {
            app.connections[0]
                .live
                .as_mut()
                .unwrap()
                .activity
                .transaction = state;
            let mut frame = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 600.))),
                    ..Default::default()
                },
                |ui| app.shell(ui),
            );
            frame.textures_delta.clear();
            let toolbar_label = |label: &str| {
                frame.shapes.iter().find_map(|s| {
                    let Shape::Text(text) = &s.shape else {
                        return None;
                    };
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    (rect.bottom() <= WORKSPACE_BAR_HEIGHT && text.galley.text() == label)
                        .then_some(rect)
                })
            };
            let highlighted = |icon: Icon| {
                let text = toolbar_label(&char::from(icon).to_string()).unwrap();
                frame.shapes.iter().any(|s| {
                    matches!(&s.shape, Shape::Rect(r) if r.rect.height() == ui::ACTION_HEIGHT
                        && r.rect.contains_rect(text) && r.fill != egui::Color32::TRANSPARENT)
                })
            };
            assert_eq!(highlighted(Icon::Check), commit);
            assert_eq!(highlighted(Icon::Undo2), rollback);
            for label in [
                "Commit",
                "Rollback",
                "Transação aberta",
                "Transação abortada",
            ] {
                assert!(toolbar_label(label).is_none());
            }
        }
    }

    #[test]
    fn invalid_objects_toolbar_follows_the_profile_clicked_in_the_explorer() {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(settings::Settings {
                profiles: vec![
                    database::Profile {
                        name: "Vendas".into(),
                        ..Default::default()
                    },
                    database::Profile {
                        name: "Contabilidade".into(),
                        engine: database::Engine::Oracle,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
        );
        let icon = char::from(Icon::FileWarning).to_string();
        app.new_tab(None, String::new(), Some(1));
        click_tab_focus_label(&mut app, "Vendas");
        assert_eq!(app.selected, Some(0));
        assert_eq!(app.tab().unwrap().connection, Some(1));
        let output = tab_focus_frame(&mut app, vec![]);
        assert!(!output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(text) if text.galley.text() == icon)
        }));
        output.drop_without_applying_deltas();

        app.new_tab(None, String::new(), Some(0));
        click_tab_focus_label(&mut app, "Contabilidade");
        assert_eq!(app.selected, Some(1));
        assert_eq!(app.tab().unwrap().connection, Some(0));
        click_tab_focus_label(&mut app, &icon);
        let tab = app.tab().unwrap();
        assert!(tab.invalid_objects.is_some());
        assert_eq!(tab.connection, Some(1));
    }

    #[test]
    fn auto_pairs_preference_reaches_the_editor_independently_of_indentation() {
        for enabled in [false, true] {
            let mut app = App::new(
                &egui::Context::default(),
                Ok(settings::Settings {
                    auto_pairs: enabled,
                    auto_indent: !enabled,
                    ..Default::default()
                }),
            );
            app.new_tab(None, String::new(), None);
            tab_focus_frame(&mut app, vec![]).drop_without_applying_deltas();
            for text in ["SELECT ", "(", "id"] {
                tab_focus_frame(&mut app, vec![Event::Text(text.into())])
                    .drop_without_applying_deltas();
            }
            assert_eq!(
                app.tab().unwrap().editor.text,
                if enabled { "SELECT (id)" } else { "SELECT (id" }
            );
        }
    }

    #[test]
    fn auto_indent_preference_reaches_the_active_query_on_a_word_boundary() {
        for enabled in [false, true] {
            let mut app = App::new(
                &egui::Context::default(),
                Ok(settings::Settings {
                    auto_indent: enabled,
                    ..Default::default()
                }),
            );
            let sql = "SELECT id FROM";
            app.new_tab(None, sql.into(), None);
            app.tab_mut()
                .unwrap()
                .editor
                .restore_selection([sql.len(); 2]);
            tab_focus_frame(&mut app, vec![]).drop_without_applying_deltas();
            tab_focus_frame(&mut app, vec![Event::Text(" ".into())]).drop_without_applying_deltas();
            let expected = if enabled {
                "SELECT id\n  FROM "
            } else {
                "SELECT id FROM "
            };
            assert_eq!(app.tab().unwrap().editor.text, expected);
            tab_focus_frame(&mut app, vec![Event::Text("clientes".into())])
                .drop_without_applying_deltas();
            assert_eq!(
                app.tab().unwrap().editor.text.as_str(),
                format!("{expected}clientes")
            );
        }
    }

    #[test]
    fn main_actions_fit_the_small_window_and_use_existing_confirmations() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![database::Profile {
                    production: true,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        app.sidebar = true;
        app.layout.explorer_width = 336.;
        app.selected = Some(0);
        app.connections[0].connecting =
            Some(crate::provider::Session::with_catalog(Default::default()));
        app.poll();
        app.connections[0]
            .live
            .as_mut()
            .unwrap()
            .activity
            .transaction = Transaction::Open;

        let frame = |app: &mut App, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        let click = |app: &mut App, icon| {
            let mut output = frame(app, vec![]);
            output.textures_delta.clear();
            let glyph = char::from(icon).to_string();
            let pos = output
                .shapes
                .iter()
                .find_map(|s| {
                    if let Shape::Text(text) = &s.shape
                        && text.galley.text() == glyph
                    {
                        let rect = Rect::from_min_size(text.pos, text.galley.size());
                        if rect.bottom() <= WORKSPACE_BAR_HEIGHT
                            && rect.left() > app.layout.explorer_width
                            && s.clip_rect.contains_rect(rect)
                        {
                            return Some(rect.center());
                        }
                    }
                    None
                })
                .unwrap_or_else(|| panic!("Toolbar icon {icon:?} is clipped"));
            for pressed in [true, false] {
                let events = vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ];
                frame(app, events).drop_without_applying_deltas();
            }
            pos
        };

        click(&mut app, Icon::Play);
        assert!(app.dialog.is_none() && app.active.is_none());
        app.new_tab(None, "SELECT id FROM clientes WHERE id = 1".into(), Some(0));
        click(&mut app, Icon::Wand);
        frame(&mut app, vec![]).drop_without_applying_deltas();
        assert_eq!(
            app.tab().unwrap().editor.text,
            "SELECT id\n  FROM clientes\n WHERE id = 1"
        );
        assert!(app.dialog.is_none());
        app.new_tab(None, "SELECT 1".into(), Some(0));
        click(&mut app, Icon::History);
        assert!(egui::Popup::is_any_open(&ctx));
        egui::Popup::close_all(&ctx);
        let run = click(&mut app, Icon::Play);
        assert!(matches!(
            app.dialog,
            Some(Dialog::ConfirmWrite { connection: 0, .. })
        ));
        app.dialog = None;
        app.tab_mut().unwrap().output = Output::Waiting {
            sql: "SELECT 1".into(),
            script: true,
        };
        assert_eq!(click(&mut app, Icon::Square), run);
        assert!(matches!(app.tab().unwrap().output, Output::Idle));
        assert_eq!(click(&mut app, Icon::Play), run);
        assert!(matches!(app.dialog, Some(Dialog::ConfirmWrite { .. })));
        app.dialog = None;
        click(&mut app, Icon::Check);
        assert!(matches!(
            app.dialog,
            Some(Dialog::ConfirmTransaction(0, TxRequest::Commit))
        ));
        app.dialog = None;
        click(&mut app, Icon::PanelLeft);
        assert!(!app.sidebar);
        let sql = "SELECT*\nFROM TB_CLIENTES_FORNECEDORES A";
        app.new_tab(None, sql.into(), Some(0));
        app.tab_mut()
            .unwrap()
            .editor
            .restore_selection([sql.len(); 2]);
        click(&mut app, Icon::TextSelect);
        frame(&mut app, vec![]).drop_without_applying_deltas();
        assert_eq!(
            app.tab().unwrap().editor.selection_indices(),
            [0, sql.len()]
        );
        let script = "SELECT 1;\nSELECT 'ação';\nSELECT 3;";
        app.new_tab(None, script.into(), Some(0));
        app.tab_mut().unwrap().editor.restore_selection([19; 2]);
        click(&mut app, Icon::TextSelect);
        frame(&mut app, vec![]).drop_without_applying_deltas();
        assert_eq!(app.tab().unwrap().editor.selection_indices(), [10, 24]);
        assert_eq!(app.tab().unwrap().editor.current_sql(), "SELECT 'ação';");
        app.new_tab(None, "SELECT 1".into(), Some(0));
        click(&mut app, Icon::MessageSquareCode);
        assert_eq!(app.tab().unwrap().editor.text.as_str(), "-- SELECT 1");
        click(&mut app, Icon::MessageSquareCode);
        assert_eq!(app.tab().unwrap().editor.text.as_str(), "SELECT 1");
        click(&mut app, Icon::Ellipsis);
        assert!(egui::Popup::is_any_open(&ctx));
        egui::Popup::close_all(&ctx);
        let postgres = frame(&mut app, vec![]);
        let warning_icon = char::from(Icon::FileWarning).to_string();
        assert!(!postgres.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(t) if t.pos.y < WORKSPACE_BAR_HEIGHT && t.galley.text() == warning_icon)
        }));
        postgres.drop_without_applying_deltas();
        app.sidebar = true;
        app.connections[0].profile.engine = database::Engine::Oracle;
        click(&mut app, Icon::FileWarning);
        let tab = app.tab().unwrap();
        assert!(tab.invalid_objects.is_some() && !tab.sql_tab());
        assert_eq!(tab.connection, Some(0));
        let id = tab.id;
        click(&mut app, Icon::FileWarning);
        assert_eq!(app.active, Some(id));
    }

    #[test]
    fn tab_menu_opens_without_button_outline() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        for _ in 0..2 {
            app.new_tab(None, String::new(), None);
        }
        let frame = |app: &mut App, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1920., 800.))),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        frame(&mut app, vec![]).drop_without_applying_deltas();
        let out = frame(&mut app, vec![]);
        let icon_center = |icon: Icon| {
            let glyph = char::from(icon).to_string();
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t)
                        if (WORKSPACE_BAR_HEIGHT..2. * WORKSPACE_BAR_HEIGHT).contains(&t.pos.y)
                            && t.galley.text() == glyph =>
                    {
                        Some(Rect::from_min_size(t.pos, t.galley.size()).center())
                    }
                    _ => None,
                })
                .unwrap()
        };
        let arrow = icon_center(Icon::ChevronDown);
        for s in &out.shapes {
            if let Shape::Rect(r) = &s.shape
                && r.rect.contains(arrow)
                && r.rect.height() <= WORKSPACE_BAR_HEIGHT
                && r.rect.width() < 160.
            {
                assert!(r.stroke.is_empty());
            }
        }
        out.drop_without_applying_deltas();
        let mut events = vec![Event::PointerMoved(arrow)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos: arrow,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        frame(&mut app, events).drop_without_applying_deltas();
        assert!(egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn home_appears_without_a_tab_when_the_workspace_is_empty() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        let check = |app: &mut App, home_visible: bool| {
            let frame = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 600.))),
                    ..Default::default()
                },
                |ui| app.shell(ui),
            );
            let visible = |label: &str| {
                frame
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
            };
            assert!(!visible("Início"));
            assert_eq!(visible("Conectar banco"), home_visible);
            assert_eq!(visible("Consulta aberta"), !home_visible);
            frame.drop_without_applying_deltas();
        };
        check(&mut app, true);
        app.new_tab(Some("Consulta aberta".into()), String::new(), None);
        check(&mut app, false);
        app.close_tab(app.active.unwrap(), false);
        check(&mut app, true);
    }

    #[test]
    fn active_tab_stays_in_the_header_after_resizing_and_switching() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: [0, 1]
                    .into_iter()
                    .map(|accent| database::Profile {
                        name: format!("Perfil {accent}"),
                        accent: Some(accent),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }),
        );
        for index in 1..=16 {
            app.new_tab(
                Some(format!("SQL {index}")),
                format!("SELECT {index};"),
                Some(index % 2),
            );
        }
        let frame = |app: &mut App, width, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(width, 550.))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| app.shell(ui))
        };
        for width in [1920., 800., 1080., 1260.] {
            frame(&mut app, width, vec![]).drop_without_applying_deltas();
            let mut out = frame(&mut app, width, vec![]);
            out.textures_delta.clear();
            let position = |label: &str| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == label => {
                            let rect = Rect::from_min_size(t.pos, t.galley.size());
                            (s.clip_rect.contains_rect(rect)
                                && rect.top() >= WORKSPACE_BAR_HEIGHT
                                && rect.bottom() <= 2. * WORKSPACE_BAR_HEIGHT)
                                .then_some(rect.center())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("Tab {label} not visible in header at {width}"))
            };
            position("SQL 16");
            let pos = position("SQL 15");
            let mut events = vec![Event::PointerMoved(pos)];
            for pressed in [true, false] {
                events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let clicked = frame(&mut app, width, events);
            assert_eq!(clicked.platform_output.num_completed_passes, 1);
            assert_eq!(app.tab().unwrap().name, "SQL 15");
            assert_eq!(app.selected, Some(1));
            let label_color = |label: &str| {
                clicked.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        Some(text.galley.job.sections[0].format.color)
                    }
                    _ => None,
                })
            };
            assert!(label_color("SELECT 15;").is_some());
            assert_eq!(label_color("SELECT 16;"), None);
            assert_eq!(
                label_color("SQL 15"),
                Some(theme::Palette::for_profile(app.dark, None).text)
            );
            clicked.drop_without_applying_deltas();
            app.cycle_tabs(false);
        }
    }
}
