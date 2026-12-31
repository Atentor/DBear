//! Shortcut preferences use a private draft. Neither capture nor a file preview
//! changes the active window until Save or completion of the setup wizard.
use super::{App, Dialog, preferences::Job};
use egui::{Align, Button, ComboBox, Context, Event, Key, Layout, RichText, ScrollArea, Ui, vec2};
use shortcuts::{
    Action, Bindings, Chord, Group, MAX_KEYS, bindings,
    import::PRESETS,
    profile::{self, Preview},
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};
use theme::{Icon, bold};
use ui::{Kind, action, palette};

#[derive(Default, Clone, Copy, PartialEq)]
enum Filter {
    #[default]
    All,
    Changed,
    Unassigned,
}

enum Page {
    List,
    Edit(Edit),
    Preview(String, Preview),
}

struct Edit {
    command: Action,
    assigned: Vec<Chord>,
    recording: Option<usize>,
    error: Option<String>,
}

pub(crate) struct Draft {
    keys: Bindings,
    page: Page,
    query: String,
    group: Option<Group>,
    filter: Filter,
    status: Option<Result<String, String>>,
    job: Option<Job<Option<Preview>>>,
}

impl App {
    pub(crate) fn open_shortcuts(&mut self) {
        self.dialog = Some(Dialog::Keymap(Box::new(Draft::new(&self.ctx))));
    }

    // Before egui routes Tab, Escape, text or clipboard events to widgets.
    pub(crate) fn capture_shortcut(&mut self, events: &mut Vec<Event>) {
        let draft = match &mut self.dialog {
            Some(Dialog::Keymap(draft)) => Some(draft.as_mut()),
            Some(Dialog::Setup(setup)) => setup.shortcut_draft(),
            _ => None,
        };
        if let Some(draft) = draft
            && let Page::Edit(edit) = &mut draft.page
            && edit.recording.is_some()
        {
            edit.capture(events);
        }
    }

    pub(crate) fn shortcut_dialog(&mut self, ctx: &Context) {
        let Some(Dialog::Keymap(draft)) = &mut self.dialog else {
            return;
        };
        let modal = ui::dialog(ctx, egui::Id::unique("keyboard-preferences"), 820., |ui| {
            let height = (ui::dialog_body_height(ctx) - 6.).min(540.);
            draft.editor(ui, height, false)
        });
        if modal.inner {
            let keys = draft.keys.clone();
            self.dialog = None;
            if *bindings(ctx) != keys {
                shortcuts::install(ctx, keys);
                self.persist();
            }
        } else if modal.should_close() && draft.dismiss() {
            self.dialog = None;
        }
    }
}

impl Draft {
    pub(super) fn new(ctx: &Context) -> Self {
        Self {
            keys: (*bindings(ctx)).clone(),
            page: Page::List,
            query: String::new(),
            group: None,
            filter: Filter::All,
            status: None,
            job: None,
        }
    }

    pub(super) fn into_keys(self) -> Bindings {
        self.keys
    }

    pub(super) fn dismiss(&mut self) -> bool {
        if self.job.is_some() {
            return false;
        }
        match &mut self.page {
            Page::List => return true,
            Page::Edit(edit) if edit.recording.is_some() => {
                edit.recording = None;
                edit.error = None;
            }
            _ => self.page = Page::List,
        }
        false
    }

    /// Only the list allows navigating between setup steps. Edits and file
    /// previews have their own Apply and Back actions.
    pub(super) fn wizard_ui(&mut self, ui: &mut Ui, height: f32) -> bool {
        let list = matches!(self.page, Page::List);
        ui.scope(|ui| {
            self.editor(ui, height, true);
        });
        list && self.job.is_none() && matches!(self.page, Page::List)
    }

    fn editor(&mut self, ui: &mut Ui, height: f32, wizard: bool) -> bool {
        self.poll();
        theme::color_profile(ui, None);
        ui.spacing_mut().item_spacing = vec2(8., 8.);
        let header = ui.horizontal(|ui| {
            ui.label(theme::icon(Icon::Keyboard, 22., palette(ui).accent));
            ui.label(RichText::new("Atalhos").font(bold(if wizard { 18. } else { 20. })));
            if matches!(self.page, Page::List) {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.job.is_none() {
                        self.files(ui);
                        if wizard {
                            self.reset_button(ui);
                        }
                    } else if wizard {
                        ui::busy(ui);
                    }
                });
            }
        });
        // In setup, the subpage actions replace the wizard footer.
        let height = if wizard {
            height - header.response.rect.height() - ui.spacing().item_spacing.y
        } else {
            height
        };
        match &mut self.page {
            Page::List => return self.list(ui, height, wizard),
            Page::Edit(edit) => {
                if let Some(apply) = edit.ui(ui, height, &self.keys) {
                    if apply {
                        self.keys.set(edit.command, edit.assigned.clone());
                    }
                    self.page = Page::List;
                }
            }
            Page::Preview(title, preview) => {
                if let Some(apply) = review(ui, height, title, preview, &self.keys, wizard) {
                    if apply {
                        self.keys = preview.keys.clone();
                        self.query.clear();
                        self.group = None;
                        self.filter = Filter::All;
                        let message = if wizard {
                            "Os atalhos serão ativados ao concluir o assistente."
                        } else {
                            "Revise os atalhos e clique em Salvar para ativá-los."
                        };
                        self.status = Some(Ok(message.into()));
                    }
                    self.page = Page::List;
                }
            }
        }
        false
    }

    fn poll(&mut self) {
        if let Some(result) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            match result {
                Ok(Some(preview)) => self.page = Page::Preview("Importar atalhos".into(), preview),
                Ok(None) => self.status = Some(Ok("Perfil exportado.".into())),
                Err(error) => self.status = Some(Err(error)),
            }
        }
    }

    fn files(&mut self, ui: &mut Ui) {
        if action(ui, Icon::Download, "Exportar", Kind::Plain)
            .on_hover_text("Salvar os atalhos em edição em um perfil JSON do DBear")
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("DBear", &["json"])
                .set_file_name("atalhos-dbear.json")
                .save_file()
        {
            let keys = self.keys.clone();
            self.job = Some(Job::start(ui.ctx(), move || {
                save_profile(&path, &keys)?;
                Ok(None)
            }));
        }
        if action(ui, Icon::Upload, "Importar", Kind::Plain)
            .on_hover_text("PL/SQL Developer (.ini), DBeaver (.csv), pgAdmin ou DBear (.json)")
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("Atalhos", &["ini", "csv", "json"])
                .add_filter("PL/SQL Developer", &["ini"])
                .add_filter("DBeaver / Eclipse", &["csv"])
                .add_filter("pgAdmin / DBear", &["json"])
                .pick_file()
        {
            let keys = self.keys.clone();
            self.job = Some(Job::start(ui.ctx(), move || {
                read_profile(&path, &keys).map(Some)
            }));
        }
        let parent = ui.layer_id();
        ComboBox::from_id_salt("shortcut-presets")
            .selected_text("Usar perfil")
            .width(135.)
            .show_ui(ui, |ui| {
                theme::color_profile(ui, None);
                ui.ctx().set_sublayer(parent, ui.layer_id());
                ui.set_min_width(185.);
                if ui.selectable_label(false, "DBear (padrão)").clicked() {
                    self.page = Page::Preview(
                        "Padrão do DBear".into(),
                        Preview::replace(Bindings::default()),
                    );
                    ui.close();
                }
                for &name in PRESETS {
                    if ui.selectable_label(false, name).clicked() {
                        self.page = Page::Preview(format!("Perfil {name}"), Preview::preset(name));
                        ui.close();
                    }
                }
            });
    }

    fn reset_button(&mut self, ui: &mut Ui) {
        let label = "Restaurar padrão";
        let width = ui
            .painter()
            .layout_no_wrap(label.into(), bold(13.), palette(ui).text)
            .size()
            .x
            + 33.;
        if action(
            ui,
            Icon::RotateCcw,
            if ui.available_width() >= width {
                label
            } else {
                ""
            },
            Kind::Plain,
        )
        .on_hover_text("Rever os atalhos de fábrica do DBear")
        .clicked()
        {
            self.page = Page::Preview(
                "Padrão do DBear".into(),
                Preview::replace(Bindings::default()),
            );
        }
    }

    fn list(&mut self, ui: &mut Ui, height: f32, wizard: bool) -> bool {
        let p = palette(ui);
        let busy = self.job.is_some();
        let filter_changed = self.filters(ui);
        let mut available = height - 48.;
        if let Some(result) = self.status.as_ref() {
            let (message, color) = match result {
                Ok(msg) => (msg, p.accent),
                Err(msg) => (msg, p.danger),
            };
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(message).color(color)).truncate())
                    .on_hover_text(message);
            });
            available -= 40.;
        }
        let query = normalized(&self.query);
        let rows: Vec<_> = Action::ALL
            .iter()
            .copied()
            .filter(|&a| {
                self.group.is_none_or(|group| a.group() == group)
                    && match self.filter {
                        Filter::All => true,
                        Filter::Changed => self.keys.modified(a),
                        Filter::Unassigned => self.keys.keys(a).is_empty(),
                    }
                    && (query.is_empty()
                        || normalized(a.label()).contains(&query)
                        || normalized(self.keys.hint(a)).contains(&query)
                        || normalized(a.group().label()).contains(&query))
            })
            .collect();
        let (header, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 30.), egui::Sense::hover());
        ui.painter().rect_filled(header, 5., p.subtle);
        let area = header.left() + 10.;
        let width = header.width() - 60.; // Reserve space for the pencil and scrollbar.
        let name = area + width * 0.19;
        let shortcut = area + width * 0.68;
        let font = egui::TextStyle::Button.resolve(ui.style());
        for (x, title) in [(area, "Área"), (name, "Comando"), (shortcut, "Atalho")] {
            ui.painter().text(
                egui::pos2(x, header.center().y),
                egui::Align2::LEFT_CENTER,
                title,
                font.clone(),
                p.muted,
            );
        }
        let count = if rows.len() == 1 {
            "1 comando".into()
        } else {
            format!("{} comandos", rows.len())
        };
        ui.painter().text(
            header.right_center() - vec2(12., 0.),
            egui::Align2::RIGHT_CENTER,
            count,
            font,
            p.muted,
        );
        let mut edit = None;
        let h = (ui.text_style_height(&egui::TextStyle::Button) + 12.).max(33.);
        let spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 2.;
        let stride = h + ui.spacing().item_spacing.y;
        let height = ((available - 43.) / stride).floor().max(3.) * stride;
        let mut scroll = ScrollArea::vertical()
            .id_salt("shortcut-list")
            .min_scrolled_height(height)
            .max_height(height)
            .auto_shrink([false, false]);
        if filter_changed {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show_rows(ui, h, rows.len(), |ui, range| {
            for &command in &rows[range] {
                if shortcut_row(ui, &self.keys, command, h, (area, name, shortcut)) && !busy {
                    edit = Some(command);
                }
            }
        });
        ui.spacing_mut().item_spacing.y = spacing;
        if let Some(command) = edit {
            self.status = None;
            self.page = Page::Edit(Edit {
                command,
                assigned: self.keys.keys(command).to_vec(),
                recording: None,
                error: None,
            });
        }
        if wizard {
            return false;
        }
        ui.separator();
        let mut save = false;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                self.reset_button(ui);
                if busy {
                    ui::busy(ui);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    save = action(ui, Icon::Check, "Salvar", Kind::Primary).clicked();
                    if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                        ui.close();
                    }
                });
            });
        });
        save
    }

    fn filters(&mut self, ui: &mut Ui) -> bool {
        let before = (self.group, self.filter);
        let mut changed = false;
        let layer = ui.layer_id();
        ui.horizontal(|ui| {
            let width = ui.available_width() - 308. - 2. * ui.spacing().item_spacing.x;
            ui.allocate_ui(vec2(width, 32.), |ui| {
                let id = ui.make_persistent_id("search-shortcut");
                changed = ui::dialog_text_field(
                    ui,
                    id,
                    &mut self.query,
                    "Buscar comando ou tecla",
                    false,
                )
                .response
                .changed();
            });
            ui.spacing_mut().interact_size.y = 36.;
            ComboBox::from_id_salt("shortcut-area")
                .width(154.)
                .truncate()
                .selected_text(self.group.map_or("Todas as áreas", Group::label))
                .show_ui(ui, |ui| {
                    theme::color_profile(ui, None);
                    ui.ctx().set_sublayer(layer, ui.layer_id());
                    ui.selectable_value(&mut self.group, None, "Todas as áreas");
                    for &group in Group::ALL {
                        ui.selectable_value(&mut self.group, Some(group), group.label());
                    }
                });
            let filters = [
                (Filter::All, "Todos"),
                (Filter::Changed, "Modificados"),
                (Filter::Unassigned, "Sem atalho"),
            ];
            ComboBox::from_id_salt("shortcut-filter")
                .width(154.)
                .truncate()
                .selected_text(filters.iter().find(|f| f.0 == self.filter).unwrap().1)
                .show_ui(ui, |ui| {
                    theme::color_profile(ui, None);
                    ui.ctx().set_sublayer(layer, ui.layer_id());
                    for (filter, label) in filters {
                        ui.selectable_value(&mut self.filter, filter, label);
                    }
                });
        });
        changed || before != (self.group, self.filter)
    }
}

fn normalized(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            'á' | 'à' | 'ã' | 'â' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

fn shortcut_row(
    ui: &mut Ui,
    keys: &Bindings,
    command: Action,
    h: f32,
    (area, name, shortcut): (f32, f32, f32),
) -> bool {
    let p = palette(ui);
    let hint = display(keys, command);
    let default = display(Bindings::factory(), command);
    let modified = keys.modified(command);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::click());
    let hover = resp.hovered() || resp.has_focus();
    if hover {
        ui.painter().rect_filled(rect, 4., p.hover);
    } else if modified {
        ui.painter().rect_filled(rect, 4., p.tint);
    }
    let y = rect.center().y;
    let label = |text: &str, x: f32, width: f32, color| {
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.into(),
            egui::TextStyle::Body.resolve(ui.style()),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        let galley = ui.painter().layout_job(job);
        ui.painter()
            .galley(egui::pos2(x, y - galley.size().y * 0.5), galley, color);
    };
    label(command.group().label(), area, name - area - 8., p.muted);
    label(command.label(), name, shortcut - name - 12., p.text);
    let assigned = keys.keys(command);
    let font = egui::TextStyle::Button.resolve(ui.style());
    if assigned.is_empty() {
        ui.painter().text(
            egui::pos2(shortcut, y),
            egui::Align2::LEFT_CENTER,
            hint,
            font.clone(),
            p.muted,
        );
    }
    let mut x = shortcut;
    for (index, key) in assigned.iter().enumerate() {
        let text = ui
            .painter()
            .layout_no_wrap(key.to_string(), font.clone(), p.accent);
        let size = vec2(text.size().x + 16., text.size().y + 4.);
        let remaining = assigned.len() - index;
        let reserve = if remaining > 1 { 32. } else { 0. };
        if x + size.x + reserve > rect.right() - 32. {
            ui.painter().text(
                egui::pos2(x, y),
                egui::Align2::LEFT_CENTER,
                format!("+{remaining}"),
                font.clone(),
                p.muted,
            );
            break;
        }
        let cap = egui::Rect::from_min_size(egui::pos2(x, y - size.y / 2.), size);
        ui.painter()
            .rect(cap, 5., p.bg, (1., p.line), egui::StrokeKind::Inside);
        ui.painter()
            .galley(cap.center() - text.size() / 2., text, p.accent);
        x += size.x + 6.;
    }
    if hover || modified {
        ui::glyph(
            ui,
            rect.right_center() - vec2(16., 0.),
            Icon::Pencil,
            14.,
            p.accent,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, command.label()));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{}  ·  {hint}\nPadrão do DBear  ·  {default}",
            command.label()
        ))
        .clicked()
}

fn display(keys: &Bindings, command: Action) -> &str {
    match keys.hint(command) {
        "" => "Sem atalho",
        text => text,
    }
}

fn read_profile(path: &Path, keys: &Bindings) -> Result<Preview, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take(profile::FILE_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| format!("Erro ao ler os atalhos. {e}"))?;
    profile::read(&bytes, keys)
}

fn save_profile(path: &Path, keys: &Bindings) -> Result<(), String> {
    let bytes = profile::export(keys)?;
    let save = || -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    };
    save().map_err(|e| format!("Erro ao exportar os atalhos. {e}"))
}

impl Edit {
    fn capture(&mut self, events: &mut Vec<Event>) {
        events.retain(|event| {
            match event {
                Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => {
                    let Some(i) = self.recording else {
                        return false;
                    };
                    if *key == Key::Escape && modifiers.is_none() {
                        self.recording = None;
                        self.error = None;
                    } else if *key <= Key::F24 {
                        let key = Chord::from_event(*key, *modifiers);
                        if let Err(error) = key.validate(self.command) {
                            self.error = Some(error.into());
                        } else if self
                            .assigned
                            .iter()
                            .enumerate()
                            .any(|(j, k)| i != j && *k == key)
                        {
                            self.error =
                                Some("Essa tecla já está atribuída a este comando.".into());
                        } else {
                            if i == self.assigned.len() {
                                self.assigned.push(key);
                            } else {
                                self.assigned[i] = key;
                            }
                            self.recording = None;
                            self.error = None;
                        }
                    }
                }
                Event::Copy | Event::Paste(_) | Event::Cut => {
                    self.error = Some("Atalho reservado para a área de transferência.".into());
                }
                Event::Key { .. } | Event::Text(_) | Event::Ime(_) => {}
                _ => return true,
            }
            false
        });
    }

    fn recording_ui(&mut self, ui: &mut Ui, index: usize) {
        let p = palette(ui);
        ui.label(if index == self.assigned.len() {
            "Novo atalho"
        } else {
            "Alterar atalho"
        });
        egui::Frame::new()
            .inner_margin(14.)
            .fill(p.tint)
            .corner_radius(6)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Pressione a combinação de teclas")
                        .font(bold(16.))
                        .color(p.accent),
                );
                ui.label("Use Esc para interromper a gravação.");
            });
        if let Some(error) = &self.error {
            ui.colored_label(p.danger, error);
        }
        if ui.button("Parar gravação").clicked() {
            self.recording = None;
            self.error = None;
        }
    }

    fn assignments_ui(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        ui.colored_label(
            p.muted,
            format!(
                "Até {MAX_KEYS} atalhos por comando. Remova todos para deixar o comando sem atalho."
            ),
        );
        let mut remove = None;
        let mut promote = None;
        for (i, key) in self.assigned.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                let button = Button::new(RichText::new(key.to_string()).color(p.accent));
                let record = ui
                    .add_sized([200., 32.], button)
                    .on_hover_text("Gravar outra combinação")
                    .clicked();
                if action(ui, Icon::Pencil, "Alterar", Kind::Plain).clicked() || record {
                    self.recording = Some(i);
                }
                if action(ui, Icon::X, "Remover", Kind::Plain).clicked() {
                    remove = Some(i);
                }
                if i != 0 && ui.button("Tornar principal").clicked() {
                    promote = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.assigned.remove(i);
        }
        if let Some(i) = promote {
            self.assigned.swap(0, i);
        }
        if self.assigned.len() < MAX_KEYS
            && action(ui, Icon::Plus, "Adicionar atalho", Kind::Plain).clicked()
        {
            self.recording = Some(self.assigned.len());
        }
    }

    fn ui(&mut self, ui: &mut Ui, height: f32, keys: &Bindings) -> Option<bool> {
        let p = palette(ui);
        let conflicts = keys.conflicts(self.command, &self.assigned);
        ScrollArea::vertical()
            .id_salt(("edit-shortcut", self.command, self.recording))
            .auto_shrink([false, false])
            .max_height(height)
            .show(ui, |ui| {
                ui.heading(self.command.label());
                ui.colored_label(
                    p.muted,
                    format!(
                        "{}   ·   Padrão do DBear   {}",
                        self.command.group().label(),
                        display(Bindings::factory(), self.command)
                    ),
                );
                ui.separator();
                if let Some(index) = self.recording {
                    self.recording_ui(ui, index);
                } else {
                    self.assignments_ui(ui);
                    if !conflicts.is_empty() {
                        ui.separator();
                        ui.label(
                            RichText::new("Teclas que serão transferidas")
                                .color(p.danger)
                                .strong(),
                        );
                        for &other in &conflicts {
                            for key in keys
                                .keys(other)
                                .iter()
                                .filter(|k| self.assigned.contains(k))
                            {
                                ui.label(format!(
                                    "{key}  ·  {}  /  {}",
                                    other.group().label(),
                                    other.label()
                                ));
                            }
                        }
                    }
                }
            });
        ui.separator();
        ui.horizontal(|ui| {
            if self.recording.is_none()
                && action(ui, Icon::RotateCcw, "Restaurar padrão", Kind::Plain).clicked()
            {
                self.assigned = Bindings::factory().keys(self.command).to_vec();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let accept = if conflicts.is_empty() {
                    "Aplicar"
                } else {
                    "Transferir e aplicar"
                };
                if self.recording.is_none()
                    && action(ui, Icon::Check, accept, Kind::Primary).clicked()
                {
                    Some(true)
                } else if action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        })
        .inner
    }
}

fn review(
    ui: &mut Ui,
    height: f32,
    title: &str,
    preview: &Preview,
    current: &Bindings,
    wizard: bool,
) -> Option<bool> {
    let p = palette(ui);
    let changed: Vec<_> = Action::ALL
        .iter()
        .copied()
        .filter(|&a| current.keys(a) != preview.keys.keys(a))
        .collect();
    let scroll = ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt("shortcut-review")
        .max_height(height);
    scroll.show(ui, |ui| {
        ui.heading(title);
        ui.label(format!(
            "{} reconhecidos   ·   {} comandos alterados   ·   {} transferências   ·   {} ignorados",
            preview.recognized,
            changed.len(),
            preview.transfers.len(),
            preview.skipped.len()
        ));
        let hint = if wizard {
            "Aplicar atualiza a lista. Os atalhos entram em vigor ao concluir o assistente."
        } else {
            "Aplicar atualiza a lista em edição. Salvar ativa as mudanças na IDE."
        };
        ui.colored_label(p.muted, hint);
        if !preview.transfers.is_empty() {
            ui.colored_label(p.danger, "Estas teclas sairão dos comandos à esquerda");
            for text in &preview.transfers {
                ui.label(text);
            }
        }
        if !preview.skipped.is_empty() {
            ui.collapsing("Ver entradas ignoradas", |ui| {
                for text in &preview.skipped {
                    ui.label(text);
                }
            });
        }
        ui.separator();
        if changed.is_empty() {
            ui.colored_label(p.muted, "Não há alterações para aplicar.");
        }
        for a in &changed {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{}  /  {}", a.group().label(), a.label()));
                ui.colored_label(p.muted, display(current, *a));
                ui.label("→");
                ui.colored_label(
                    if preview.keys.keys(*a).is_empty() {
                        p.danger
                    } else {
                        p.accent
                    },
                    display(&preview.keys, *a),
                );
            });
        }
    });
    ui.separator();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if !changed.is_empty() && action(ui, Icon::Check, "Aplicar", Kind::Primary).clicked() {
            Some(true)
        } else if action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked() {
            Some(false)
        } else {
            None
        }
    })
    .inner
}

#[cfg(test)]
#[path = "shortcut_tests.rs"]
mod tests;
