use crate::model::App;
use egui::{Align, Context, Id, Label, Layout, RichText, ScrollArea, Sense, Ui, vec2};
use theme::{Icon, bold};
use ui::{Kind, action, palette};

const ATENTOR: &str = "https://atentor.com";
const DBEAR_SITE: &str = "https://dbear.atentor.com";

impl App {
    pub(super) fn help_dialog(&mut self, ctx: &Context, title: &str, body: impl FnOnce(&mut Ui)) {
        let modal = ui::dialog(ctx, Id::unique(("help-dialog", title)), 460., |ui| {
            theme::color_profile(ui, None);
            ui.horizontal(|ui| {
                let (logo, _) = ui.allocate_exact_size(vec2(34., 34.), Sense::hover());
                self.logo.paint(ui, logo.center(), 34.);
                ui.label(RichText::new(title).font(bold(20.)));
            });
            ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(ui::dialog_body_height(ctx))
                .show(ui, body);
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                action(ui, Icon::Check, "Fechar", Kind::Primary).clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.dialog = None;
        }
    }
}

fn heading(ui: &mut Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .font(bold(14.))
            .color(palette(ui).accent),
    );
}

pub(super) fn getting_started(ui: &mut Ui) {
    for (title, body) in [
        (
            "1. Crie uma conexão",
            "Em Arquivo → Nova conexão, escolha PostgreSQL, Oracle, MySQL ou SQL Server e informe os dados de acesso.",
        ),
        (
            "2. Abra uma consulta",
            "Selecione o perfil no Explorador e escolha Arquivo → Nova consulta. Confira a conexão da aba antes de executar.",
        ),
        (
            "3. Execute o comando",
            "Escreva uma consulta e clique em Executar. Se houver texto selecionado, o DBear executa apenas a seleção. Os resultados aparecem abaixo do editor.",
        ),
    ] {
        heading(ui, title);
        ui.label(body);
    }
}

pub(super) fn about(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 6.;
    let version = option_env!("DBEAR_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    ui.label(RichText::new(format!("Versão {version}")).font(bold(14.)));

    ui.add_space(4.);
    heading(ui, "Stack principal");
    ui.label("Rust, egui e winit");
    ui.label(if cfg!(windows) {
        "Renderização 2D pela CPU com GDI."
    } else {
        "Renderização 2D pela CPU com softbuffer."
    });

    ui.add_space(4.);
    heading(ui, "Bancos compatíveis");
    ui.label("PostgreSQL");
    ui.label("Oracle Database");
    ui.label("MySQL");
    ui.label("Microsoft SQL Server");
    ui.label("O modo Oracle Legado (OCI) requer um Oracle Client compatível.");

    ui.add_space(4.);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.;
        ui.label("Site");
        ui.hyperlink_to("dbear.atentor.com", DBEAR_SITE);
    });
    developer(ui);
}

pub(super) fn credits(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 5.;
    ui.spacing_mut().interact_size.y = 20.;
    developer(ui);
    heading(ui, "Componentes de código aberto");
    for (name, description) in [
        ("egui e winit", "Interface e integração com o sistema"),
        ("tokio-postgres", "Driver PostgreSQL"),
        ("rust-mysql-simple", "Driver MySQL"),
        ("mssql-rs", "Driver Microsoft SQL Server"),
        ("rust-oracledb, rust-oracle e ODPI-C", "Drivers Oracle"),
        ("Lucide e Feather", "Ícones da interface"),
        ("JetBrains Mono e JetBrains Mono NL", "Fontes do editor"),
    ] {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            ui.label(RichText::new(name).font(bold(14.)));
            ui.label(description);
        });
    }
    ui.separator();
    for (title, notice) in [
        (
            "Avisos de terceiros",
            include_str!("../../../THIRD_PARTY_NOTICES.md"),
        ),
        (
            "Licença do driver Oracle nativo",
            include_str!("../../../vendor/oracledb/LICENSE.txt"),
        ),
        (
            "Licença do componente RustCrypto DES",
            include_str!("../../../vendor/oracledb/LICENSE-DES.txt"),
        ),
    ] {
        ui.collapsing(title, |ui| {
            ui.add(Label::new(notice.trim()).selectable(true).wrap());
        });
    }
}

fn developer(ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.;
        ui.label("Desenvolvido pela");
        ui.hyperlink_to("atentor.com", ATENTOR);
    });
}
