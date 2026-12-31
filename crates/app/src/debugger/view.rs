use super::{Debugger, State};
use database::{
    Engine,
    debug::{Breakpoint, Command},
};
use egui::{Align, Frame, Layout, Panel, RichText, ScrollArea, Ui};
use shortcuts::Action;
use theme::{Icon, bold};
use ui::{Kind, action, bar, palette};

mod inspect;
mod launch;
mod source;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Setup,
    Variables,
    Watches,
    Stack,
    Points,
    Messages,
    Results,
}

#[derive(Default)]
pub(super) struct View {
    page: Page,
    last_state: Option<State>,
    layout: sql_editor::ReadOnlyLayout,
    cursor: Option<Breakpoint>,
    scroll: bool,
    watch: String,
    focused_input: Option<egui::Id>,
    pub(super) template: Option<usize>,
    pub(super) specification: bool,
    seen_messages: usize,
    result: Option<(database::ResultSet, data_grid::DataGrid)>,
}

impl View {
    fn track_input(&mut self, response: &egui::Response) {
        if response.has_focus() {
            self.focused_input = Some(response.id);
        }
    }

    pub(super) fn accepts_shortcut(&self, ctx: &egui::Context) -> bool {
        let Some(id) = ctx.memory(|m| m.focused()) else {
            return true;
        };
        // Function keys work while preparing the call or entering a watch.
        // Leave all editing combinations to the focused text field.
        self.focused_input == Some(id)
            && ctx.input(|i| {
                i.events
                    .iter()
                    .find_map(|event| match event {
                        egui::Event::Key {
                            key, pressed: true, ..
                        } => Some((egui::Key::F1..=egui::Key::F24).contains(key)),
                        _ => None,
                    })
                    .unwrap_or(false)
            })
    }
}

impl Debugger {
    pub(crate) fn show(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        self.view.focused_input = None;
        let old = self.view.last_state.replace(self.state);
        if old != Some(self.state) {
            self.view.result = None;
            self.view.seen_messages = self.view.seen_messages.min(self.messages.len());
            self.view.page = match self.state {
                State::Ready => {
                    self.view.cursor = None;
                    Page::Setup
                }
                State::Paused
                    if old != Some(State::Busy)
                        && matches!(self.view.page, Page::Setup | Page::Messages) =>
                {
                    Page::Variables
                }
                State::Failed => Page::Messages,
                State::Finished => Page::Results,
                _ => self.view.page,
            };
        }
        self.toolbar(ui);
        self.source_header(ui);
        let height = ui.available_height();
        let max = (height * 0.72).max(1.);
        Panel::bottom(ui.scope_id().with("debug-inspector"))
            .frame(Frame::NONE.fill(p.surface))
            .default_size((height * 0.38).clamp(162., 262.).min(max))
            .size_range(118.0_f32.min(max)..=max)
            .resizable(true)
            .show(ui, |ui| self.inspector(ui));
        if self.view.specification
            && let Some(text) = self
                .routine
                .as_ref()
                .and_then(|r| r.specification.as_deref())
        {
            ScrollArea::both().id_salt("package-spec").show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(text).font(theme::script_text_font(ui)))
                        .extend()
                        .selectable(true),
                );
            });
        } else if self.source.text.is_empty() {
            let hint = match self.state {
                State::Loading => "Consultando o código da rotina e os recursos de depuração…",
                State::Failed => "Consulte o diagnóstico em Mensagens.",
                _ => "Código-fonte indisponível para esta rotina.",
            };
            note(ui, hint);
        } else {
            self.source_view(ui);
        }
        if self.confirm {
            self.confirm_launch(ui);
        }
    }

    pub(super) fn cursor_line(&self) -> Option<usize> {
        self.view
            .cursor
            .filter(|point| !self.reveal && point.oid == self.source.oid)
            .map(|point| point.line)
            .or_else(|| self.paused.as_ref().map(|pause| pause.line))
            .filter(|line| *line > 0)
    }

    fn editable(&self) -> bool {
        matches!(self.state, State::Ready | State::Paused)
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let paused = self.state == State::Paused;
        let active = matches!(
            self.state,
            State::Ready | State::Running | State::Paused | State::Busy
        );
        let ready = self.state == State::Ready
            && self.routine.as_ref().is_some_and(|r| {
                if self.attach {
                    r.can_attach
                        && (self.engine != Engine::Oracle || !self.session_id.trim().is_empty())
                } else {
                    r.invocation.as_ref().is_some_and(|template| {
                        template.is_empty() || !self.invocation.trim().is_empty()
                    })
                }
            });
        bar(ui, 37., 7., p.surface, |ui| {
            let compact = ui.available_width() < 645.;
            let (icon, label) = match self.state {
                State::Finished | State::Failed => (Icon::RefreshCw, "Recarregar"),
                State::Running | State::Paused | State::Busy => (Icon::Play, "Continuar"),
                _ if self.attach => (Icon::Link2, "Aguardar"),
                _ => (Icon::BugPlay, "Depurar"),
            };
            let enabled = ready
                || paused
                || (matches!(self.state, State::Finished | State::Failed) && self.worker.is_none());
            if button(
                ui,
                enabled,
                icon,
                label,
                Kind::Primary,
                Action::DebugContinue,
                ui.available_width() < 270.,
            ) {
                self.primary();
            }
            if button(
                ui,
                paused,
                Icon::StepForward,
                "Avançar",
                Kind::Plain,
                Action::DebugStepOver,
                compact,
            ) {
                self.command(Command::StepOver);
            }
            if button(
                ui,
                paused,
                Icon::CornerDownRight,
                "Entrar",
                Kind::Plain,
                Action::DebugStepInto,
                compact,
            ) {
                self.command(Command::StepInto);
            }
            if button(
                ui,
                active || self.state == State::Loading,
                Icon::Square,
                "Parar",
                Kind::Danger,
                Action::DebugStop,
                compact,
            ) {
                self.stop();
            }
            ui::spacer(ui);
            let line = self.cursor_line();
            if button(
                ui,
                self.editable() && line.is_some(),
                Icon::CircleDot,
                "Ponto de parada",
                Kind::Plain,
                Action::DebugBreakpoint,
                compact,
            ) && let Some(line) = line
            {
                self.toggle_breakpoint(line);
            }
            if ui.available_width() > 85. {
                let (text, ink) = match self.state {
                    State::Loading => ("Preparando…", p.muted),
                    State::Ready => ("Pronto", p.accent),
                    State::Running if self.attach => ("Aguardando pausa", p.warning),
                    State::Running => ("Em execução", p.accent),
                    State::Paused => ("Em pausa", p.accent),
                    State::Busy => ("Aguardando servidor…", p.muted),
                    State::Stopping => ("Parando…", p.warning),
                    State::Finished => ("Finalizado", p.accent),
                    State::Failed => ("Falha", p.danger),
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(text).color(ink).font(bold(13.))).truncate(),
                    );
                });
            }
        });
    }

    fn source_header(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        bar(ui, 31., 7., p.subtle, |ui| {
            if self.production {
                ui.label(RichText::new("PRODUÇÃO").color(p.danger).font(bold(12.)));
                ui::spacer(ui);
            }
            let spec = self.routine.as_ref().and_then(|r| r.specification.as_ref());
            if spec.is_some() {
                ui.selectable_value(&mut self.view.specification, false, "Corpo");
                ui.selectable_value(&mut self.view.specification, true, "Especificação");
            }
            if !self.source.text.is_empty() && ui::tool(ui, Icon::Copy, "Copiar código-fonte") {
                ui.ctx().copy_text(
                    if self.view.specification {
                        spec.unwrap_or(&self.source.text)
                    } else {
                        &self.source.text
                    }
                    .clone(),
                );
            }
            if let Some(pause) = &self.paused
                && pause.line > 0
                && action(
                    ui,
                    Icon::LocateFixed,
                    &format!("Linha {}", pause.line),
                    Kind::Selected,
                )
                .on_hover_text("Voltar à linha de execução")
                .clicked()
            {
                self.reveal = true;
                self.view.specification = false;
            }
            let title = if self.source.title.is_empty() {
                &self.target.name
            } else {
                &self.source.title
            };
            let path = format!("{title}   ·   {}", self.destination);
            ui.add(egui::Label::new(path.as_str()).truncate())
                .on_hover_text(&path);
        });
    }

    fn inspector(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let width = ui.available_width();
        let split = width >= 850. && self.paused.is_some();
        if split {
            if self.view.page == Page::Stack {
                self.view.page = Page::Variables;
            }
            Panel::right(ui.scope_id().with("debug-stack"))
                .frame(Frame::NONE.fill(p.surface))
                .default_size((width * 0.29).clamp(250., 410.))
                .size_range(210.0..=(width * 0.5))
                .resizable(true)
                .show(ui, |ui| {
                    bar(ui, 34., 10., p.subtle, |ui| {
                        ui.label(theme::icon(Icon::ListTree, 14., p.muted));
                        ui.label(RichText::new("Pilha de chamadas").font(bold(13.)));
                    });
                    self.stack(ui);
                });
        }
        bar(ui, 34., 5., p.subtle, |ui| {
            let width = ui.available_width();
            let narrow = width < 790.;
            for (page, icon, name) in [
                (Page::Setup, Icon::SlidersHorizontal, "Parâmetros"),
                (Page::Variables, Icon::Braces, "Variáveis"),
                (Page::Watches, Icon::Eye, "Monitorar"),
                (Page::Stack, Icon::ListTree, "Pilha"),
                (Page::Points, Icon::CircleDot, "Pontos de parada"),
                (Page::Messages, Icon::MessageSquare, "Mensagens"),
                (Page::Results, Icon::Rows3, "Resultado"),
            ] {
                if split && page == Page::Stack {
                    continue;
                }
                let selected = page == self.view.page;
                let title = if narrow && (!selected || width < 350.) {
                    ""
                } else {
                    name
                };
                let kind = if selected {
                    Kind::Selected
                } else {
                    Kind::Plain
                };
                let response = action(ui, icon, title, kind).on_hover_text(name);
                if page == Page::Messages
                    && !selected
                    && self.messages.len() > self.view.seen_messages
                {
                    ui.painter().circle_filled(
                        response.rect.right_top() + egui::vec2(-4., 4.),
                        3.,
                        p.warning,
                    );
                }
                if response.clicked() {
                    self.view.page = page;
                }
            }
        });
        match self.view.page {
            Page::Setup => self.arguments_view(ui),
            Page::Variables => self.variables(ui, false),
            Page::Watches => self.variables(ui, true),
            Page::Stack => self.stack(ui),
            Page::Points => self.points(ui),
            Page::Messages => {
                self.view.seen_messages = self.messages.len();
                self.messages_view(ui);
            }
            Page::Results => self.results(ui),
        }
    }
}

fn button(
    ui: &mut Ui,
    enabled: bool,
    icon: Icon,
    name: &str,
    kind: Kind,
    key: Action,
    compact: bool,
) -> bool {
    let hint = shortcuts::bindings(ui.ctx()).tooltip(key, name);
    ui.add_enabled_ui(enabled, |ui| {
        action(ui, icon, if compact { "" } else { name }, kind)
    })
    .inner
    .on_hover_text(&hint)
    .on_disabled_hover_text(&hint)
    .clicked()
}

fn note(ui: &mut Ui, text: &str) {
    Frame::NONE.inner_margin(10).show(ui, |ui| {
        ui.label(RichText::new(text).color(palette(ui).muted));
    });
}
