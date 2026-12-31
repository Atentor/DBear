use super::{Document, SqlEditor, sql};
use egui::{Button, Label, Rect, RichText, Ui, text::CharIndex, text_edit::TextEditOutput};
use theme::{Icon, Palette};

/// One-based positions in the editor's source, with zero for an unknown position.
pub struct CompilerDiagnostic {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl SqlEditor {
    pub fn set_compiler_diagnostics(&mut self, diagnostics: Vec<CompilerDiagnostic>) {
        Document::sync_editor(
            &mut self.highlighted,
            &mut self.brackets,
            self.engine,
            &self.text,
            &mut self.tools.bookmarks,
        );
        let lines = self.highlighted.as_ref().unwrap().count();
        let first = diagnostics
            .iter()
            .position(|error| (1..=lines).contains(&error.line))
            .unwrap_or(0);
        self.diagnostics = diagnostics;
        self.go_to_diagnostic(first);
    }

    fn go_to_diagnostic(&mut self, index: usize) {
        self.current_diagnostic = index;
        self.diagnostic_width = 0;
        if let Some(error) = self.diagnostics.get(index)
            && let Some(doc) = self.highlighted.as_ref()
            && let Some(at) = doc.source_position(error.line, error.column)
        {
            if error.column > 0 {
                // Oracle reports a position, not a length. Extend identifiers from
                // that exact position, leaving punctuation and insertion points local.
                let tail = self.text[doc.cursor_byte(at)..]
                    .lines()
                    .next()
                    .unwrap_or("");
                self.diagnostic_width = match sql::tokens(self.engine, tail).next() {
                    Some((
                        sql::Kind::Word
                        | sql::Kind::Identifier
                        | sql::Kind::Parameter
                        | sql::Kind::Number,
                        token,
                    )) => token.chars().count(),
                    _ => 1,
                };
            }
            self.restore_selection([at, at]);
            self.request_focus();
        }
    }

    pub(super) fn diagnostic_rect(&self, out: &TextEditOutput) -> Option<Rect> {
        let error = self.diagnostics.get(self.current_diagnostic)?;
        let col = error.column.checked_sub(1)?;
        let row = out.galley.rows.get(error.line.checked_sub(1)?)?;
        let mut rect = row.rect().translate(out.galley_pos.to_vec2());
        let x = rect.left();
        rect.min.x = x + row.x_offset(CharIndex(col));
        // Even a missing token at the end of an empty line has a visible mark.
        rect.max.x = (x + row.x_offset(CharIndex(col.saturating_add(self.diagnostic_width))))
            .max(rect.min.x + 5.);
        Some(rect)
    }

    pub(super) fn show_diagnostic(&mut self, ui: &mut Ui) {
        let index = self.current_diagnostic;
        let Some(error) = self.diagnostics.get(index) else {
            return;
        };
        let total = self.diagnostics.len();
        let palette = Palette::for_ui(ui);
        let mut target = None;
        egui::Frame::new()
            .fill(palette.subtle)
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.;
                let message = ui
                    .add(
                        Label::new(RichText::new(&error.message).color(palette.text).strong())
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(&error.message);
                if message.clicked() {
                    target = Some(index);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.;
                    ui.label(
                        RichText::new(format!("Erro {} de {total}", index + 1))
                            .size(12.)
                            .color(palette.danger),
                    );
                    if total > 1 {
                        for (icon, hint, dest) in [
                            (
                                Icon::ChevronLeft,
                                "Erro anterior",
                                (index + total - 1) % total,
                            ),
                            (Icon::ChevronRight, "Próximo erro", (index + 1) % total),
                        ] {
                            if ui
                                .add(Button::new(theme::icon(icon, 14., palette.text)).frame(false))
                                .on_hover_text(hint)
                                .clicked()
                            {
                                target = Some(dest);
                            }
                        }
                    }
                    if error.line > 0 {
                        ui.separator();
                        let location = match error.column {
                            0 => format!("Linha {}", error.line),
                            col => format!("Linha {}, coluna {col}", error.line),
                        };
                        if ui
                            .add(
                                Label::new(RichText::new(location).size(12.).color(palette.muted))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text("Ir para o erro")
                            .clicked()
                        {
                            target = Some(index);
                        }
                    }
                });
            });
        if let Some(index) = target {
            self.go_to_diagnostic(index);
        }
    }
}
