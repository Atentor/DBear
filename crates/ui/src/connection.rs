use crate::{Kind, action, glyph, palette, tool};
use database::{Profile, TlsMode};
use egui::{Color32, Frame, RichText, TextEdit, Ui, vec2};
use theme::{Icon, bold};

pub enum ConnectAction {
    Cancel,
    Test(Profile),
    Connect(Profile),
    PickCa,
}

pub struct ConnectionForm {
    pub profile: Profile,
    port: String,
    pub password: String,
    pub remember: bool,
    pub status: Option<Result<String, String>>,
    focus: bool,
    show_password: bool,
}

impl ConnectionForm {
    pub fn new(profile: Profile, remember: bool) -> Self {
        Self {
            port: profile.port.to_string(),
            profile,
            password: String::new(),
            remember,
            status: None,
            focus: true,
            show_password: false,
        }
    }

    fn validated(&self) -> Result<Profile, String> {
        let mut p = self.profile.clone();
        p.port = self
            .port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or("Informe uma porta de 1 a 65535.")?;
        p.host = p.host.trim().to_string();
        if p.host.is_empty() || p.database.trim().is_empty() || p.user.trim().is_empty() {
            return Err("Informe host, banco de dados e usuário.".into());
        }
        if p.host.contains("://") || p.host.contains('@') || p.host.contains('/') {
            return Err("Use somente o DNS ou IP do servidor no campo Host.".into());
        }
        p.name = p.name.trim().to_string();
        if p.name.is_empty() {
            p.name = format!("{} · {}", p.database, p.host);
        }
        p.ca_file = p.ca_file.trim().to_string();
        Ok(p)
    }

    pub fn show(&mut self, ctx: &egui::Context, busy: bool) -> Option<ConnectAction> {
        let mut act = None;
        let modal = egui::Modal::new(egui::Id::unique("connect"))
            .frame(
                Frame::popup(&ctx.global_style())
                    .inner_margin(22)
                    .corner_radius(12),
            )
            .backdrop_color(Color32::from_black_alpha(90))
            .show(ctx, |ui| {
                let p = palette(ui);
                ui.set_width(444.);
                ui.spacing_mut().item_spacing = vec2(10., 8.);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(38., 38.), egui::Sense::hover());
                    ui.painter().rect_filled(r, 9, p.tint);
                    glyph(ui, r.center(), Icon::Database, 21., p.accent);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        ui.label(RichText::new("Conexão PostgreSQL").font(bold(19.)));
                        ui.label(
                            RichText::new("Use as credenciais do banco no RestGo.")
                                .size(13.)
                                .color(p.muted),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if tool(ui, Icon::X, "Fechar") {
                            act = Some(ConnectAction::Cancel)
                        }
                    });
                });
                ui.add_space(3.);
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 170.).max(190.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            let mut changed = false;
                            let focus = std::mem::take(&mut self.focus);
                            let edit = !self.profile.host.is_empty();
                            let a = field(
                                ui,
                                "Nome da conexão",
                                &mut self.profile.name,
                                "Ex. Produção",
                                false,
                            );
                            if focus && !edit {
                                a.request_focus();
                            }
                            changed |= a.changed();
                            ui.horizontal(|ui| {
                                let width = ui.available_width();
                                ui.vertical(|ui| {
                                    ui.set_width(width - 105.);
                                    changed |= field(
                                        ui,
                                        "Host",
                                        &mut self.profile.host,
                                        "Servidor ou endereço IP",
                                        false,
                                    )
                                    .changed();
                                });
                                ui.vertical(|ui| {
                                    ui.set_width(95.);
                                    changed |=
                                        field(ui, "Porta", &mut self.port, "5432", false).changed();
                                });
                            });
                            ui.horizontal(|ui| {
                                let width = (ui.available_width() - 10.) / 2.;
                                ui.vertical(|ui| {
                                    ui.set_width(width);
                                    changed |= field(
                                        ui,
                                        "Banco de dados",
                                        &mut self.profile.database,
                                        "Nome do banco",
                                        false,
                                    )
                                    .changed();
                                });
                                ui.vertical(|ui| {
                                    ui.set_width(width);
                                    changed |= field(
                                        ui,
                                        "Usuário",
                                        &mut self.profile.user,
                                        "Usuário PostgreSQL",
                                        false,
                                    )
                                    .changed();
                                });
                            });
                            ui.horizontal(|ui| {
                                let w = ui.available_width() - 42.;
                                ui.vertical(|ui| {
                                    ui.set_width(w);
                                    let resp = field(
                                        ui,
                                        "Senha",
                                        &mut self.password,
                                        "Senha do banco",
                                        !self.show_password,
                                    );
                                    if focus && edit {
                                        resp.request_focus();
                                    }
                                    changed |= resp.changed();
                                });
                                if tool(
                                    ui,
                                    if self.show_password {
                                        Icon::EyeOff
                                    } else {
                                        Icon::Eye
                                    },
                                    "Mostrar ou ocultar senha",
                                ) {
                                    self.show_password = !self.show_password;
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("TLS").font(bold(13.)));
                                changed |= ui
                                    .radio_value(
                                        &mut self.profile.tls,
                                        TlsMode::VerifyFull,
                                        "Verificar certificado e host",
                                    )
                                    .changed();
                                changed |= ui
                                    .radio_value(
                                        &mut self.profile.tls,
                                        TlsMode::Disable,
                                        "Desativado",
                                    )
                                    .changed();
                            });
                            if self.profile.tls == TlsMode::VerifyFull {
                                ui.horizontal(|ui| {
                                    let w = ui.available_width() - 42.;
                                    ui.vertical(|ui| {
                                        ui.set_width(w);
                                        changed |= field(
                                            ui,
                                            "Certificado CA opcional",
                                            &mut self.profile.ca_file,
                                            "Usar certificados do sistema",
                                            false,
                                        )
                                        .changed();
                                    });
                                    if tool(ui, Icon::FolderOpen, "Selecionar arquivo PEM") {
                                        act = Some(ConnectAction::PickCa);
                                    }
                                });
                            } else {
                                ui.colored_label(
                                    p.warning,
                                    "Tráfego sem criptografia. Use apenas em rede confiável.",
                                );
                            }
                            if changed {
                                self.status = None;
                            }
                            ui.checkbox(
                                &mut self.remember,
                                "Salvar perfil neste computador, sem a senha",
                            );
                        });
                        if busy {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Conectando ao PostgreSQL…");
                            });
                        } else if let Some(status) = &self.status {
                            match status {
                                Ok(ok) => ui.colored_label(p.accent, ok),
                                Err(err) => ui.colored_label(p.danger, err),
                            };
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        if action(ui, Icon::Cable, "Testar", Kind::Outline).clicked() {
                            match self.validated() {
                                Ok(p) => act = Some(ConnectAction::Test(p)),
                                Err(e) => self.status = Some(Err(e)),
                            }
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            if action(ui, Icon::Plug, "Conectar", Kind::Primary).clicked()
                                || (!busy
                                    && act.is_none()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                            {
                                match self.validated() {
                                    Ok(p) => act = Some(ConnectAction::Connect(p)),
                                    Err(e) => self.status = Some(Err(e)),
                                }
                            }
                        });
                        if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                            act = Some(ConnectAction::Cancel);
                        }
                    });
                });
            });
        if modal.should_close() {
            return Some(ConnectAction::Cancel);
        }
        act
    }
}

fn field(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    password: bool,
) -> egui::Response {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.;
        ui.label(RichText::new(label).font(bold(13.)));
        ui.add(
            TextEdit::singleline(value)
                .password(password)
                .hint_text(hint)
                .margin(egui::Margin::symmetric(9, 7))
                .desired_width(f32::INFINITY),
        )
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_address_and_preserves_identifier_case() {
        let mut form = ConnectionForm::new(
            Profile {
                host: "example.org".into(),
                database: "Loja".into(),
                user: "João".into(),
                ..Default::default()
            },
            true,
        );
        let p = form.validated().unwrap();
        assert_eq!(p.name, "Loja · example.org");
        assert_eq!(p.tls, TlsMode::VerifyFull);
        form.port = "0".into();
        assert!(form.validated().is_err());
        form.port = "5432".into();
        form.profile.host = "postgres://user:secret@host".into();
        assert!(form.validated().is_err());
    }
}
