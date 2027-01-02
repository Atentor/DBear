use crate::{ACTION_HEIGHT, Kind, action, dialog, dialog_body_height, glyph, palette, tool};
use database::{Engine, Profile, SqlServerAuth, TlsMode};
use egui::{RichText, TextEdit, Ui, vec2};
use std::collections::HashMap;
use theme::{Icon, bold};
use zeroize::{Zeroize, Zeroizing};
mod oracle_client;
mod tns;

pub use oracle_client::{OracleClientDownload, OracleClientProgress, OracleClientSetup};

pub enum ConnectAction {
    Cancel,
    Test(Profile),
    ListDatabases(Profile),
    Connect(Profile),
    PickCa,
    PickMySqlCert,
    PickMySqlKey,
    PickOracleClient,
    DownloadOracleClient,
    PickOracleWallet,
    PickOracleTns,
}

pub struct ConnectionForm {
    pub profile: Profile,
    port: String,
    pub password: String,
    pub remember: bool,
    pub remember_password: bool,
    pub status: Option<Result<String, String>>,
    pub available_databases: Option<Vec<String>>,
    // Keep the original binding separate from the editable connection parameters.
    saved_profile: Option<Profile>,
    aliases: Vec<tns::Alias>,
    // Switching to OCI must never weaken the native driver's TLS policy.
    native_oracle_tls: TlsMode,
    drafts: HashMap<Engine, ProviderDraft>,
    focus: bool,
    show_password: bool,
}

struct ProviderDraft {
    profile: Profile,
    port: String,
    password: Zeroizing<String>,
    remember_password: bool,
    native_oracle_tls: TlsMode,
}

impl Drop for ConnectionForm {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

fn hba_rejection(message: &str) -> bool {
    message.starts_with("[28000]") && message.contains("pg_hba.conf")
}

fn certificate_hint(message: &str) -> Option<&'static str> {
    let (_, reason) = message.split_once("invalid peer certificate: ")?;
    match reason {
        reason if reason.contains("CaUsedAsEndEntity") => Some(
            "O servidor apresentou um certificado de CA. O primeiro certificado da cadeia deve identificar o servidor (CA:FALSE).",
        ),
        "UnknownIssuer" => Some(
            "Emissor desconhecido. Confira os certificados intermediários no servidor. Se a CA for privada, selecione o arquivo PEM da CA.",
        ),
        _ => None,
    }
}

impl ConnectionForm {
    pub fn new(mut profile: Profile, remember: bool) -> Self {
        if profile.engine != Engine::SqlServer {
            profile.sql_server_auth = SqlServerAuth::Login;
        }
        if profile.sql_server_auth != SqlServerAuth::Login {
            profile.credential_id = None;
            profile.user.clear();
        }
        if profile.sql_server_auth.requires_verified_tls() {
            profile.tls = TlsMode::VerifyFull;
        }
        let saved_profile = profile.credential_id.as_ref().map(|_| profile.clone());
        profile.credential_id = None;
        if !profile.can_allow_oracle_10g() {
            profile.oracle_allow_10g = false;
        }
        Self {
            port: profile.port.to_string(),
            native_oracle_tls: if profile.oracle_legacy {
                TlsMode::VerifyFull
            } else {
                profile.tls
            },
            remember_password: remember && saved_profile.is_some(),
            saved_profile,
            aliases: Vec::new(),
            profile,
            password: String::new(),
            remember,
            status: None,
            available_databases: None,
            drafts: HashMap::new(),
            focus: true,
            show_password: false,
        }
    }

    /// Reuse the vault entry only for the original destination and login policy.
    fn saved_reference(&self) -> Option<&str> {
        let saved = self.saved_profile.as_ref()?;
        let draft = &self.profile;
        if saved.engine == draft.engine
            && draft.sql_server_auth == SqlServerAuth::Login
            && saved.mysql_key_file == draft.mysql_key_file.trim()
            && saved.mysql_cert_file == draft.mysql_cert_file.trim()
            && saved.oracle_allow_10g == draft.oracle_allow_10g
            && saved.oracle_wallet_dir == draft.oracle_wallet_dir.trim()
            && (draft.engine != Engine::Oracle
                || (saved.oracle_sid == draft.oracle_sid
                    && saved.oracle_legacy == draft.oracle_legacy
                    && (!draft.oracle_legacy
                        || saved.oracle_client_dir == draft.oracle_client_dir.trim())))
            && saved.host == draft.host.trim()
            && Some(saved.port) == self.port.trim().parse::<u16>().ok()
            && saved.database == draft.database
            && saved.user == draft.user
            && saved.tls == draft.tls
            && saved.ca_file
                == if draft.engine == Engine::Oracle && draft.oracle_legacy {
                    ""
                } else {
                    draft.ca_file.trim()
                }
        {
            saved.credential_id.as_deref()
        } else {
            None
        }
    }

    pub fn using_saved_password(&self) -> bool {
        self.password.is_empty() && self.saved_reference().is_some()
    }

    pub fn saved_password_unavailable(&mut self, message: String) {
        self.saved_profile = None;
        self.show_password = false;
        self.status = Some(Err(message));
    }

    fn change_engine(&mut self, engine: Engine) {
        if self.profile.engine == engine {
            return;
        }
        let mut next = self
            .drafts
            .remove(&engine)
            .unwrap_or_else(|| ProviderDraft {
                profile: Profile {
                    engine,
                    port: engine.default_port(),
                    ..Default::default()
                },
                port: engine.default_port().to_string(),
                password: Zeroizing::new(String::new()),
                remember_password: false,
                native_oracle_tls: TlsMode::VerifyFull,
            });
        next.profile.name = std::mem::take(&mut self.profile.name);
        next.profile.accent = self.profile.accent;
        next.profile.production = self.profile.production;
        next.profile.read_only = self.profile.read_only;
        next.profile.autocommit = self.profile.autocommit;
        std::mem::swap(&mut next.profile, &mut self.profile);
        std::mem::swap(&mut next.port, &mut self.port);
        std::mem::swap(&mut *next.password, &mut self.password);
        std::mem::swap(&mut next.remember_password, &mut self.remember_password);
        std::mem::swap(&mut next.native_oracle_tls, &mut self.native_oracle_tls);
        self.drafts.insert(next.profile.engine, next);
        self.aliases.clear();
        self.show_password = false;
        self.status = None;
        self.available_databases = None;
        self.focus = true;
    }

    fn clear_destination(&mut self) {
        // An exception for one service or trust policy must not follow edits.
        self.profile.oracle_allow_10g = false;
        self.password.zeroize();
        self.show_password = false;
        self.available_databases = None;
        self.status = None;
    }

    fn set_oracle_allow_10g(&mut self, allow: bool) {
        let allow = allow && self.profile.can_allow_oracle_10g();
        if self.profile.oracle_allow_10g != allow {
            self.clear_destination();
            self.profile.oracle_allow_10g = allow;
        }
    }

    fn oracle_options(&mut self, legacy: bool, sid: bool) {
        if self.profile.oracle_legacy != legacy {
            if legacy {
                self.native_oracle_tls = self.profile.tls;
                // An explicit check in this mode is required for a TCP login.
                self.profile.tls = TlsMode::VerifyFull;
            } else {
                self.profile.tls = self.native_oracle_tls;
            }
            self.profile.oracle_legacy = legacy;
            self.clear_destination();
        }
        if self.profile.oracle_sid != sid {
            self.profile.oracle_sid = sid;
            self.clear_destination();
        }
    }

    pub fn set_oracle_client_dir(&mut self, dir: String) {
        if self.profile.oracle_client_dir != dir {
            self.profile.oracle_client_dir = dir;
            self.clear_destination();
        }
    }

    pub fn set_oracle_wallet_dir(&mut self, dir: String) {
        if self.profile.oracle_wallet_dir != dir {
            self.profile.oracle_wallet_dir = dir;
            self.clear_destination();
        }
    }

    pub fn set_ca_file(&mut self, path: String) {
        if self.profile.ca_file != path {
            self.profile.ca_file = path;
            if self.profile.engine == Engine::Oracle {
                self.clear_destination();
            }
            self.status = None;
            self.available_databases = None;
        }
    }

    fn set_tls(&mut self, mode: TlsMode) {
        if mode != self.profile.tls {
            if self.profile.engine == Engine::Oracle && !self.profile.oracle_legacy {
                self.clear_destination();
            }
            self.profile.tls = mode;
            self.available_databases = None;
            self.status = None;
        }
    }

    fn sql_server_auth(&mut self, mode: SqlServerAuth) {
        if mode == self.profile.sql_server_auth {
            return;
        }
        self.profile.sql_server_auth = mode;
        self.password.zeroize();
        self.remember_password = false;
        self.show_password = false;
        self.status = None;
        self.available_databases = None;
        if mode.requires_verified_tls() {
            self.set_tls(TlsMode::VerifyFull);
        }
    }
    fn validated(&self) -> Result<Profile, String> {
        let mut p = self.profile.clone();
        p.port = if p.named_sql_server() {
            p.engine.default_port()
        } else {
            self.port
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or("Informe uma porta de 1 a 65535.")?
        };
        p.host = p.host.trim().to_string();
        p.oracle_wallet_dir = p.oracle_wallet_dir.trim().to_owned();
        if p.oracle_legacy || p.tls != TlsMode::VerifyFull || p.engine != Engine::Oracle {
            p.oracle_wallet_dir.clear();
        }
        p.check_oracle_wallet()?;
        if p.oracle_allow_10g && !p.can_allow_oracle_10g() {
            return Err("O verificador 10G exige o driver Oracle nativo e TCPS com verificação de certificado e host.".into());
        }
        if p.engine == Engine::Oracle {
            p.show_all_databases = false;
            p.database = p.database.trim().to_owned();
            if p.database.is_empty() {
                return Err(if p.oracle_sid {
                    "Informe o SID da instância Oracle."
                } else {
                    "Informe o nome do serviço Oracle (Service Name)."
                }
                .into());
            }
            if p.oracle_legacy {
                if p.tls != TlsMode::Disable {
                    return Err("O driver legado exige TCP. Confirme a conexão sem TCPS ou selecione o driver nativo.".into());
                }
                p.ca_file.clear();
                p.oracle_client_dir = p.oracle_client_dir.trim().to_owned();
                if !p.oracle_client_dir.is_empty() {
                    let dir = std::path::Path::new(&p.oracle_client_dir);
                    // The worker checks the library and architecture. Opening
                    // the directory here could block the UI on a mapped drive.
                    if !dir.is_absolute()
                        || p.oracle_client_dir.replace('/', "\\").starts_with(r"\\")
                    {
                        return Err("Use o caminho absoluto de uma pasta local confiável do Oracle Instant Client.".into());
                    }
                }
            } else {
                p.oracle_client_dir.clear();
            }
            if p.tls == TlsMode::Require {
                return Err("Use TCPS com verificação de certificado e host.".into());
            }
            if p.host.is_empty() || p.user.trim().is_empty() {
                return Err("Informe o host e o usuário Oracle.".into());
            }
        } else {
            p.oracle_sid = false;
            p.oracle_legacy = false;
            p.oracle_client_dir.clear();
        }
        if p.engine == Engine::MySql {
            p.mysql_cert_file = p.mysql_cert_file.trim().to_owned();
            p.mysql_key_file = p.mysql_key_file.trim().to_owned();
            p.check_mysql_identity()?;
            p.schema.clear();
            if p.show_all_databases && p.database.trim().is_empty() {
                p.database = "information_schema".into();
            }
        } else if p.engine == Engine::SqlServer {
            p.sql_server_auth.check_platform()?;
            p.sql_server_endpoint()?;
            if p.integrated_login() {
                if p.sql_server_auth == SqlServerAuth::Kerberos && p.tls != TlsMode::VerifyFull {
                    return Err("Kerberos exige TLS com verificação de certificado e host.".into());
                }
                p.user = if p.windows_login() {
                    "Windows"
                } else {
                    "Kerberos"
                }
                .into();
            } else if p.sql_server_auth == SqlServerAuth::Entra {
                if self.password.trim().is_empty() {
                    return Err("Informe um token de acesso do Microsoft Entra.".into());
                }
                if p.tls != TlsMode::VerifyFull {
                    return Err("Microsoft Entra exige TLS verificado.".into());
                }
                p.user = "Microsoft Entra".into();
            }
            if p.show_all_databases && p.database.trim().is_empty() {
                p.database = "master".into();
            }
        } else if p.show_all_databases && p.database.trim().is_empty() {
            p.database = "postgres".into();
        }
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
        if p.tls == TlsMode::Require {
            p.ca_file.clear();
        } else {
            p.ca_file = p.ca_file.trim().to_string();
        }
        p.credential_id = self.saved_reference().map(str::to_owned);
        if p.oracle_allow_10g && p.credential_id.is_none() && self.password.is_empty() {
            return Err("Digite a senha para permitir o verificador 10G neste perfil.".into());
        }
        Ok(p)
    }

    fn oracle_fields(
        &mut self,
        ui: &mut Ui,
        act: &mut Option<ConnectAction>,
        client: &OracleClientSetup<'_>,
    ) {
        let mut legacy = self.profile.oracle_legacy;
        let mut sid = self.profile.oracle_sid;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.label(RichText::new("Driver Oracle").font(bold(13.)));
                egui::ComboBox::from_id_salt("oracle-driver")
                    .width(width)
                    .selected_text(if legacy { "Legado (OCI)" } else { "Nativo" })
                    .show_ui(ui, |ui| {
                        theme::color_profile(ui, self.profile.accent);
                        ui.selectable_value(&mut legacy, false, "Nativo");
                        ui.selectable_value(&mut legacy, true, "Legado (OCI)");
                    });
            });
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.label(RichText::new("Identificação do banco").font(bold(13.)));
                egui::ComboBox::from_id_salt("oracle-destination")
                    .width(width)
                    .selected_text(if sid { "SID" } else { "Service Name" })
                    .show_ui(ui, |ui| {
                        theme::color_profile(ui, self.profile.accent);
                        ui.selectable_value(&mut sid, false, "Service Name");
                        ui.selectable_value(&mut sid, true, "SID");
                    });
            });
        });
        self.oracle_options(legacy, sid);
        if !self.aliases.is_empty() {
            self.tns_fields(ui, act);
        }
        if legacy {
            self.oracle_client_fields(ui, act, client);
            ui.horizontal_wrapped(|ui| {
                let mut tcp = self.profile.tls == TlsMode::Disable;
                if ui.checkbox(&mut tcp, "Conectar por TCP sem TCPS").changed() {
                    self.set_tls(if tcp {
                        TlsMode::Disable
                    } else {
                        TlsMode::VerifyFull
                    });
                    self.clear_destination();
                }
                ui.colored_label(
                    palette(ui).warning,
                    "Sem TLS. Use apenas em rede confiável.",
                );
            });
        }
    }

    fn tls_fields(&mut self, ui: &mut Ui, act: &mut Option<ConnectAction>) {
        let oracle = self.profile.engine == Engine::Oracle;
        let mut tls = self.profile.tls;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(if oracle {
                    "Segurança da conexão (TCPS)"
                } else {
                    "Segurança da conexão (TLS)"
                })
                .font(bold(15.)),
            );
            ui.radio_value(
                &mut tls,
                TlsMode::VerifyFull,
                "Verificar certificado e host",
            )
            .on_hover_text("verify-full · Exige TLS e verifica a identidade do servidor.");
            if !oracle && !self.profile.sql_server_auth.requires_verified_tls() {
                ui.radio_value(&mut tls, TlsMode::Require, "Exigir criptografia")
                    .on_hover_text("require · Exige TLS sem validar a CA ou o nome do servidor.");
            }
            if !self.profile.sql_server_auth.requires_verified_tls() {
                ui.radio_value(&mut tls, TlsMode::Disable, "Desativado")
                    .on_hover_text(if self.profile.engine == Engine::SqlServer {
                        "O servidor ainda pode exigir TLS."
                    } else {
                        "disable · Conecta sem TLS."
                    });
            }
        });
        self.set_tls(tls);
        if self.profile.tls == TlsMode::VerifyFull {
            if oracle {
                if ui.available_width() >= 540. {
                    ui.columns_const(|[ca, wallet]| {
                        self.ca_field(ca, act);
                        self.wallet_field(wallet, act);
                    });
                } else {
                    self.ca_field(ui, act);
                    self.wallet_field(ui, act);
                }
                if !self.profile.oracle_wallet_dir.is_empty() {
                    ui.small("Use uma pasta local confiável com certificados PEM e, para mTLS, chave PKCS#8 sem senha. A Wallet substitui o campo de CA. O driver pode apresentar seu certificado ao servidor.");
                }
            } else {
                self.ca_field(ui, act);
            }
            if self.profile.engine == Engine::MySql {
                ui.collapsing("Certificado de cliente (mTLS)", |ui| {
                    let (cert, browse) = labeled_input(
                        ui,
                        "Certificado PEM",
                        TextEdit::singleline(&mut self.profile.mysql_cert_file)
                            .hint_text("client-cert.pem"),
                        Some((Icon::FolderOpen, "Selecionar certificado do cliente")),
                    );
                    if browse {
                        *act = Some(ConnectAction::PickMySqlCert);
                    }
                    let (key, browse) = labeled_input(
                        ui,
                        "Chave privada PEM sem senha",
                        TextEdit::singleline(&mut self.profile.mysql_key_file)
                            .hint_text("client-key.pem"),
                        Some((Icon::FolderOpen, "Selecionar chave do cliente")),
                    );
                    if browse {
                        *act = Some(ConnectAction::PickMySqlKey);
                    }
                    if cert.changed() || key.changed() {
                        self.available_databases = None;
                        self.status = None;
                    }
                });
            }
            if self.profile.can_allow_oracle_10g() {
                let mut allow = self.profile.oracle_allow_10g;
                if ui
                    .checkbox(&mut allow, "Permitir verificador de senha 10G (0x939)")
                    .changed()
                {
                    self.set_oracle_allow_10g(allow);
                }
                let p = palette(ui);
                ui.colored_label(
                    if allow { p.warning } else { p.muted },
                    "Use apenas se a conta exigir. Mesmo com TCPS, o 10G é menos seguro e não distingue maiúsculas de minúsculas.",
                );
            }
        } else if self.profile.tls == TlsMode::Require {
            ui.colored_label(
                palette(ui).warning,
                "Tráfego criptografado. A identidade do servidor não será verificada.",
            );
        } else {
            ui.colored_label(
                palette(ui).warning,
                "Tráfego sem criptografia. Use apenas em rede confiável.",
            );
        }
    }

    fn ca_field(&mut self, ui: &mut Ui, act: &mut Option<ConnectAction>) {
        let oracle = self.profile.engine == Engine::Oracle;
        let (resp, browse) = labeled_input(
            ui,
            if self.profile.engine == Engine::SqlServer {
                "Certificado do servidor (opcional)"
            } else {
                "Certificado CA opcional"
            },
            TextEdit::singleline(&mut self.profile.ca_file).hint_text(
                if self.profile.engine == Engine::SqlServer {
                    "Arquivo PEM do próprio servidor para comparação exata"
                } else if self.profile.engine != Engine::PostgreSql {
                    "Usar autoridades públicas do driver"
                } else {
                    "Usar certificados do sistema"
                },
            ),
            Some((Icon::FolderOpen, "Selecionar arquivo PEM")),
        );
        if resp.changed() {
            if oracle {
                self.clear_destination();
            }
            self.status = None;
            self.available_databases = None;
        }
        if browse {
            *act = Some(ConnectAction::PickCa);
        }
    }

    fn wallet_field(&mut self, ui: &mut Ui, act: &mut Option<ConnectAction>) {
        let (dir, browse) = labeled_input(
            ui,
            "Pasta Oracle Wallet (opcional)",
            TextEdit::singleline(&mut self.profile.oracle_wallet_dir)
                .hint_text("ewallet.pem na pasta selecionada"),
            Some((Icon::FolderOpen, "Selecionar pasta com ewallet.pem")),
        );
        if dir.changed() {
            self.clear_destination();
        }
        if browse {
            *act = Some(ConnectAction::PickOracleWallet);
        }
    }

    fn form_fields(
        &mut self,
        ui: &mut Ui,
        act: &mut Option<ConnectAction>,
        client: &OracleClientSetup<'_>,
    ) {
        ui.spacing_mut().item_spacing.y = 8.;
        let focus = std::mem::take(&mut self.focus);
        let edit = !self.profile.host.is_empty();
        if ui.available_width() >= 670. {
            ui.columns_const(|[server, access]| {
                let changed = self.server_fields(server, act, client, focus && !edit);
                self.access_fields(access, act, changed, focus && edit);
            });
        } else {
            let changed = self.server_fields(ui, act, client, focus && !edit);
            ui.separator();
            self.access_fields(ui, act, changed, focus && edit);
        }
        if self.profile.engine != Engine::Oracle || !self.profile.oracle_legacy {
            self.tls_fields(ui, act);
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.remember, "Salvar perfil");
            ui.add_enabled(
                self.remember && self.profile.sql_server_auth==SqlServerAuth::Login,
                egui::Checkbox::new(&mut self.remember_password, "Salvar senha"),
            )
            .on_hover_text("Guarda a senha no cofre de senhas do sistema após conectar. Testar não salva alterações.");
            ui.checkbox(&mut self.profile.production, "Produção")
                .on_hover_text("Destaca o perfil e pede confirmação antes de enviar SQL do editor.");
            ui.checkbox(&mut self.profile.autocommit, "Autocommit")
                .on_hover_text("Confirma alterações automaticamente. Desmarque para controlar a transação com Commit e Rollback.");
            ui.checkbox(&mut self.profile.read_only, "Somente leitura na IDE")
                .on_hover_text("Permite consultar dados e bloqueia comandos de escrita nesta IDE. O mesmo controle fica no cadeado do Explorador.");
        });
        if self.saved_profile.is_some() && !self.remember_password {
            ui.colored_label(
                palette(ui).muted,
                "Ao conectar, a senha salva será removida.",
            );
        } else if self.saved_profile.is_some()
            && self.saved_reference().is_none()
            && self.password.is_empty()
        {
            ui.colored_label(
                palette(ui).muted,
                "Os dados de conexão mudaram. Digite a senha para este destino.",
            );
        }
    }

    fn server_fields(
        &mut self,
        ui: &mut Ui,
        act: &mut Option<ConnectAction>,
        client: &OracleClientSetup<'_>,
        focus: bool,
    ) -> bool {
        let oracle = self.profile.engine == Engine::Oracle;
        let title = RichText::new("Servidor").font(bold(15.));
        if oracle && self.aliases.is_empty() {
            ui.horizontal(|ui| {
                ui.label(title);
                self.tns_fields(ui, act);
            });
        } else {
            ui.label(title);
        }
        let mut changed = false;
        let a = field(
            ui,
            "Nome da conexão",
            &mut self.profile.name,
            "Ex. Produção",
        );
        if focus {
            a.request_focus();
        }
        if a.changed() {
            self.status = None;
        }
        if oracle {
            self.oracle_fields(ui, act, client);
        }
        ui.horizontal(|ui| {
            let width = ui.available_width() - ui.spacing().item_spacing.x;
            let port_width = 76.;
            ui.vertical(|ui| {
                ui.set_width(width - port_width);
                let host_hint = if self.profile.sql_server_auth == SqlServerAuth::Kerberos {
                    "sql.empresa.com"
                } else if self.profile.engine == Engine::SqlServer {
                    r"Servidor, IP ou servidor\instância"
                } else {
                    "Servidor ou endereço IP"
                };
                changed |= field(
                    ui,
                    "Host",
                    &mut self.profile.host,
                    host_hint,
                )
                .changed();
            });
            ui.vertical(|ui| {
                ui.set_width(port_width);
                if self.profile.named_sql_server() {
                    ui.label("Porta");
                    ui.label("Auto").on_hover_text("O SQL Server Browser informa a porta da instância. Para indicar a porta manualmente, use somente o host.");
                    return;
                }
                changed |= field(
                    ui,
                    "Porta",
                    &mut self.port,
                    &self.profile.engine.default_port().to_string(),
                )
                .changed();
            });
        });
        changed
    }

    fn access_fields(
        &mut self,
        ui: &mut Ui,
        act: &mut Option<ConnectAction>,
        mut changed: bool,
        focus: bool,
    ) {
        let oracle = self.profile.engine == Engine::Oracle;
        let title = RichText::new("Acesso ao banco").font(bold(15.));
        if oracle && self.aliases.is_empty() {
            ui.horizontal(|ui| {
                ui.set_min_height(ui.spacing().interact_size.y);
                ui.label(title);
            });
        } else {
            ui.label(title);
        }
        if self.profile.engine == Engine::SqlServer {
            let mut mode = self.profile.sql_server_auth;
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut mode, SqlServerAuth::Login, "Login SQL");
                if cfg!(windows) {
                    ui.radio_value(&mut mode, SqlServerAuth::Windows, "Windows")
                        .on_hover_text("Autenticação integrada do Windows");
                } else if cfg!(any(target_os = "linux", target_os = "macos")) {
                    ui.radio_value(&mut mode, SqlServerAuth::Kerberos, "Kerberos")
                        .on_hover_text("Autenticação integrada via GSSAPI com o ticket do sistema e TLS verificado. Sem delegação de credenciais.");
                }
                ui.radio_value(&mut mode, SqlServerAuth::Entra, "Microsoft Entra")
                    .on_hover_text(
                        "Usar um token de acesso já emitido. O token fica apenas na memória.",
                    );
            });
            self.sql_server_auth(mode);
            if let Err(message) = mode.check_platform() {
                ui.colored_label(palette(ui).warning, message);
            }
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
            ui.vertical(|ui| {
                ui.set_width(width);
                changed |= field(
                    ui,
                    if oracle && self.profile.oracle_sid {
                        "SID da instância"
                    } else if oracle {
                        "Serviço (Service Name)"
                    } else {
                        "Banco de dados"
                    },
                    &mut self.profile.database,
                    if oracle && self.profile.oracle_sid {
                        "Ex. ORCL"
                    } else if oracle {
                        "Ex. FREEPDB1"
                    } else if self.profile.engine == Engine::MySql
                        && self.profile.show_all_databases
                    {
                        "Padrão: information_schema"
                    } else if self.profile.show_all_databases {
                        if self.profile.engine == Engine::SqlServer {
                            "Padrão: master"
                        } else {
                            "Padrão: postgres"
                        }
                    } else {
                        "Nome do banco"
                    },
                )
                .changed();
            });
            ui.vertical(|ui| {
                ui.set_width(width);
                if self.profile.sql_server_auth != SqlServerAuth::Login {
                    ui.label("Usuário");
                    ui.label(match self.profile.sql_server_auth {
                        SqlServerAuth::Windows => "Conta atual do Windows",
                        SqlServerAuth::Kerberos => "Ticket Kerberos atual",
                        _ => "Identidade do token",
                    });
                    return;
                }
                changed |= field(
                    ui,
                    "Usuário",
                    &mut self.profile.user,
                    if oracle {
                        "Usuário Oracle"
                    } else if self.profile.engine == Engine::MySql {
                        "Usuário MySQL"
                    } else if self.profile.engine == Engine::SqlServer {
                        "Login SQL Server"
                    } else {
                        "Usuário PostgreSQL"
                    },
                )
                .changed();
            });
        });
        if oracle && changed {
            self.profile.oracle_wallet_dir.clear();
        }
        let schema_hint = if oracle {
            "Padrão: usuário autenticado"
        } else if self.profile.engine == Engine::SqlServer {
            "Padrão do usuário (geralmente dbo)"
        } else {
            "Padrão: primeiro schema do search_path"
        };
        if self.profile.engine != Engine::MySql {
            changed |= field(ui, "Schema do workspace", &mut self.profile.schema, schema_hint)
            .on_hover_text("Informe o nome exato do schema. Para trabalhar em dois schemas, crie um perfil para cada um.")
            .changed();
        } else {
            ui.label("No MySQL, o banco selecionado também é o schema do workspace.");
        }
        if self.profile.engine.capabilities().list_databases {
            self.database_fields(ui, act);
        }
        if oracle && changed {
            self.clear_destination();
        }
        if self.profile.integrated_login() {
            if self.profile.sql_server_auth == SqlServerAuth::Kerberos {
                ui.small("Use o nome DNS completo do servidor. Confira seu ticket com klist ou obtenha um com kinit.")
                    .on_hover_text("O SPN é MSSQLSvc/servidor:porta. Para instâncias nomeadas, a porta vem do SQL Server Browser.");
            }
            if changed {
                self.status = None;
                self.available_databases = None;
            }
            return;
        }
        let saved = self.using_saved_password();
        if saved {
            self.show_password = false;
        }
        let eye = if self.show_password {
            Icon::EyeOff
        } else {
            Icon::Eye
        };
        // The mask is only visual. It is never sent to a server or written to the vault.
        let entra = self.profile.sql_server_auth == SqlServerAuth::Entra;
        let hint = if entra {
            RichText::new("Token temporário para o SQL Server")
        } else if saved {
            RichText::new("••••••••••••").color(palette(ui).text)
        } else {
            RichText::new("Senha do banco")
        };
        let (resp, toggle) = labeled_input(
            ui,
            if entra {
                "Token de acesso · somente nesta sessão"
            } else if saved {
                if cfg!(windows) {
                    "Senha · salva no Windows"
                } else {
                    "Senha · salva no cofre"
                }
            } else {
                "Senha"
            },
            TextEdit::singleline(&mut self.password)
                .password(!self.show_password)
                .hint_text(hint),
            (!saved && !entra).then_some((eye, "Mostrar ou ocultar senha")),
        );
        // Do not retain a previous dialog's password in egui's undo history.
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), resp.id) {
            state.clear_undoer();
            state.store(ui.ctx(), resp.id);
        }
        if focus {
            resp.request_focus();
        }
        if resp.changed() || changed {
            self.status = None;
            self.available_databases = None;
        }
        if saved {
            resp.on_hover_text("A senha salva será usada automaticamente. Digite uma nova para substituí-la ao conectar.");
        }
        if toggle {
            self.show_password = !self.show_password;
        }
    }

    fn database_fields(&mut self, ui: &mut Ui, act: &mut Option<ConnectAction>) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(
                    &mut self.profile.show_all_databases,
                    "Exibir todos os bancos de dados",
                )
                .changed()
            {
                self.status = None;
                self.available_databases = None;
            }
            if self.profile.show_all_databases
                && action(ui, Icon::List, "Listar bancos", Kind::Plain)
                    .on_hover_text("Consultar os bancos disponíveis com as credenciais informadas.")
                    .clicked()
            {
                match self.validated() {
                    Ok(profile) => *act = Some(ConnectAction::ListDatabases(profile)),
                    Err(error) => self.status = Some(Err(error)),
                }
            }
        });
        if let Some(names) = &self.available_databases {
            if names.is_empty() {
                ui.label("Nenhum banco disponível para este usuário.");
            } else {
                egui::ComboBox::from_id_salt("available-databases")
                    .selected_text("Selecionar banco de dados…")
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        theme::color_profile(ui, self.profile.accent);
                        for name in names {
                            if ui
                                .selectable_value(&mut self.profile.database, name.clone(), name)
                                .clicked()
                            {
                                self.status = None;
                            }
                        }
                    });
            }
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        busy: bool,
        client: OracleClientSetup<'_>,
    ) -> Option<ConnectAction> {
        let mut act = None;
        let installing = |profile: &Profile| {
            profile.engine == Engine::Oracle
                && profile.oracle_legacy
                && profile.oracle_client_dir.trim().is_empty()
                && client.installing()
        };
        let short_window = ctx.content_rect().height() < 600.;
        let id = egui::Id::unique("connect");
        let modal = dialog(ctx, id, 960., |ui| {
            theme::color_profile(ui, self.profile.accent);
            let p = palette(ui);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(32., 32.), egui::Sense::hover());
                ui.painter().rect_filled(r, 6, p.tint);
                glyph(ui, r.center(), Icon::Database, 16., p.accent);
                ui.label(RichText::new("Conexão").font(bold(20.)));
                ui.add_enabled_ui(!busy, |ui| {
                    let mut engine = self.profile.engine;
                    egui::ComboBox::from_id_salt("connection-provider")
                        .selected_text(engine.label())
                        .width(150.)
                        .show_ui(ui, |ui| {
                            theme::color_profile(ui, self.profile.accent);
                            for option in Engine::ALL {
                                ui.selectable_value(&mut engine, option, option.label());
                            }
                        });
                    self.change_engine(engine);
                });
                if matches!(self.profile.engine, Engine::MySql | Engine::SqlServer) {
                    egui::Frame::NONE
                        .fill(p.warning.gamma_multiply(0.10))
                        .stroke((1., p.warning.gamma_multiply(0.40)))
                        .corner_radius(5)
                        .inner_margin(egui::Margin::symmetric(7, 2))
                        .show(ui, |ui| {
                            ui.label(RichText::new("BETA").font(bold(12.)).color(p.warning));
                        })
                        .response
                        .on_hover_text(format!(
                            "O suporte ao {} no DBear está em fase beta.",
                            self.profile.engine.label()
                        ));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tool(ui, Icon::X, "Fechar") {
                        act = Some(ConnectAction::Cancel)
                    }
                });
            });
            let feedback_height = match self.status {
                Some(Err(_)) => {
                    if short_window {
                        82.
                    } else {
                        120.
                    }
                }
                _ if self.status.is_some() || busy || installing(&self.profile) => 32.,
                _ => 0.,
            };
            let mut body_height = dialog_body_height(ctx);
            if feedback_height > 0. {
                body_height -= feedback_height + ui.spacing().item_spacing.y;
            }
            ui.scope(|ui| {
                // Size the scroll area from the viewport budget, even when the
                // modal was shorter in the previous frame.
                ui.set_max_height(body_height.max(1.));
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            self.form_fields(ui, &mut act, &client);
                        });
                    });
            });
            let installing = installing(&self.profile);
            if busy {
                ui.horizontal(|ui| {
                    crate::busy(ui);
                    ui.label(format!("Conectando ao {}…", self.profile.engine));
                });
            } else if installing {
                client.show_progress(ui);
            } else if let Some(status) = &self.status {
                let enable_tls = egui::ScrollArea::vertical()
                    .id_salt("connection-status")
                    .max_height(feedback_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let enable_tls = feedback(ui, status, self.profile.tls);
                        if let Some(url) = client.visual_cpp_url {
                            ui.hyperlink_to("Baixar Microsoft Visual C++ Redistributable x64", url);
                        }
                        enable_tls
                    })
                    .inner;
                if enable_tls {
                    self.set_tls(TlsMode::VerifyFull);
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!busy && !installing, |ui| {
                    if action(ui, Icon::Cable, "Testar", Kind::Plain).clicked() {
                        match self.validated() {
                            Ok(p) => act = Some(ConnectAction::Test(p)),
                            Err(e) => self.status = Some(Err(e)),
                        }
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!busy && !installing, |ui| {
                        if action(ui, Icon::Plug, "Conectar", Kind::Primary).clicked()
                            || (!busy
                                && !installing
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

fn feedback(ui: &mut Ui, status: &Result<String, String>, tls: TlsMode) -> bool {
    let p = palette(ui);
    let mut enable = false;
    match status {
        Ok(ok) => {
            ui.colored_label(p.accent, ok);
        }
        Err(err) if hba_rejection(err) => {
            if tls == TlsMode::Disable {
                ui.horizontal(|ui| {
                    ui.colored_label(p.danger, "O PostgreSQL recusou a conexão sem TLS.");
                    enable = ui
                        .button("Ativar TLS")
                        .on_hover_text("Verificar certificado e host")
                        .clicked();
                });
            } else {
                ui.colored_label(p.danger,"Acesso recusado. Confira o banco, o usuário e a rede de origem autorizada no servidor.");
            }
            ui.collapsing("Detalhes do servidor", |ui| {
                ui.label(err);
            });
        }
        Err(err) if let Some(hint) = certificate_hint(err) => {
            ui.colored_label(p.danger, hint);
            ui.collapsing("Detalhes do TLS", |ui| {
                ui.label(err);
            });
        }
        Err(err) if err.contains("error performing TLS handshake: server does not support TLS") => {
            ui.colored_label(p.danger, "O servidor não aceita TLS nesta porta. A conexão exige criptografia e foi interrompida.");
        }
        Err(err) => {
            ui.colored_label(p.danger, err);
        }
    }
    enable
}

fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> egui::Response {
    labeled_input(ui, label, TextEdit::singleline(value).hint_text(hint), None).0
}

fn labeled_input(
    ui: &mut Ui,
    label: &str,
    edit: TextEdit<'_>,
    button: Option<(Icon, &str)>,
) -> (egui::Response, bool) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        ui.label(RichText::new(label).font(bold(13.)));
        let edit = edit
            .margin(egui::Margin::symmetric(10, 7))
            .desired_width(f32::INFINITY);
        if let Some((icon, hint)) = button {
            ui.horizontal(|ui| {
                let width = ui.available_width() - ACTION_HEIGHT - ui.spacing().item_spacing.x;
                (
                    ui.add_sized([width, ACTION_HEIGHT], edit),
                    tool(ui, icon, hint),
                )
            })
            .inner
        } else {
            (ui.add(edit), false)
        }
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beta_badge_follows_the_selected_provider_in_both_themes() {
        use egui::{Pos2, RawInput, Rect, Shape};

        for dark in [false, true] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            theme::apply(&ctx, dark);
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 550.));
            let mut form = ConnectionForm::new(Profile::default(), true);
            for (engine, busy) in [
                (Engine::MySql, false),
                (Engine::MySql, true),
                (Engine::SqlServer, false),
                (Engine::Oracle, false),
                (Engine::PostgreSql, false),
            ] {
                form.change_engine(engine);
                let mut render = || {
                    ctx.run_ui(
                        RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| {
                            form.show(ui.ctx(), busy, OracleClientSetup::default());
                        },
                    )
                };
                render().drop_without_applying_deltas();
                let frame = render();
                let visible = |label: &str| {
                    frame.shapes.iter().find_map(|s| {
                        let Shape::Text(t) = &s.shape else {
                            return None;
                        };
                        let rect = Rect::from_min_size(t.pos, t.galley.size());
                        (t.galley.text() == label
                            && s.clip_rect.intersect(screen).contains_rect(rect))
                        .then_some(rect)
                    })
                };
                let badge = visible("BETA");
                assert_eq!(
                    badge.is_some(),
                    matches!(engine, Engine::MySql | Engine::SqlServer)
                );
                if let Some(badge) = badge {
                    let provider = visible(engine.label()).unwrap();
                    assert!(
                        badge.left() > provider.right()
                            && badge.y_range().intersects(provider.y_range())
                    );
                    assert!(visible("Testar").is_some() && visible("Conectar").is_some());
                }
                frame.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn sql_server_named_instance_and_entra_secret_are_isolated() {
        let mut f = saved_form();
        f.change_engine(Engine::SqlServer);
        f.profile.host = r"sql\SQLEXPRESS".into();
        f.profile.user = "tester".into();
        f.profile.database = "demo".into();
        f.port = "".into();
        let p = f.validated().unwrap();
        assert_eq!(
            p.sql_server_endpoint().unwrap(),
            ("sql", Some("SQLEXPRESS"))
        );
        assert_eq!(p.endpoint_label(), r"sql\SQLEXPRESS");
        f.profile.tls = TlsMode::Require;
        f.remember_password = true;
        f.password = "secret".into();
        f.sql_server_auth(SqlServerAuth::Entra);
        assert!(f.password.is_empty() && !f.remember_password && !f.using_saved_password());
        assert!(f.validated().is_err());
        f.password = "temporary".into();
        let p = f.validated().unwrap();
        assert_eq!(p.tls, TlsMode::VerifyFull);
        assert_eq!(p.user, "Microsoft Entra");
        assert!(p.credential_id.is_none());
        f.sql_server_auth(SqlServerAuth::Login);
        assert!(f.password.is_empty());
        f.profile.host = r"sql\X,1433".into();
        assert!(f.validated().is_err());
        f.profile.host = "sql".into();
        assert!(f.validated().is_err());
    }
    #[test]
    fn sql_server_kerberos_is_a_separate_passwordless_identity() {
        let mut f = saved_form();
        f.change_engine(Engine::SqlServer);
        f.profile.host = r"sql.dbear.test\NAMED".into();
        f.profile.database = "master".into();
        f.profile.tls = TlsMode::Require;
        f.profile.user = "sql_user".into();
        f.password = "secret".into();
        f.remember_password = true;
        f.sql_server_auth(SqlServerAuth::Kerberos);
        assert!(f.password.is_empty() && !f.remember_password && !f.using_saved_password());
        assert_eq!(f.profile.tls, TlsMode::VerifyFull);
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            let validated = f.validated().unwrap();
            assert!(validated.can_login_integrated() && validated.credential_id.is_none());
            assert_eq!(validated.user, "Kerberos");
            f.profile.host = "localhost".into();
            assert!(f.validated().unwrap_err().contains("FQDN"));
            f.profile.host = "sql.dbear.test".into();
            f.sql_server_auth(SqlServerAuth::Windows);
            assert!(f.validated().is_err());
        } else {
            assert!(f.validated().is_err());
        }
        f.sql_server_auth(SqlServerAuth::Login);
        assert_eq!(f.validated().unwrap().user, "sql_user");
        assert!(f.password.is_empty());
    }

    #[test]
    fn sql_server_draft_and_authentication_are_isolated() {
        let mut f = saved_form();
        f.change_engine(Engine::SqlServer);
        assert_eq!(f.port, "1433");
        f.profile.host = "sql".into();
        f.profile.show_all_databases = true;
        f.profile.user = "dev".into();
        f.profile.schema = "app".into();
        f.password = "senha".into();
        assert_eq!(f.validated().unwrap().database, "master");
        f.change_engine(Engine::MySql);
        assert!(f.password.is_empty());
        f.change_engine(Engine::SqlServer);
        assert_eq!(f.password, "senha");
        assert_eq!(f.validated().unwrap().schema, "app");
        if cfg!(windows) {
            f.sql_server_auth(SqlServerAuth::Windows);
            f.profile.user.clear();
            let p = f.validated().unwrap();
            assert!(p.credential_id.is_none() && p.user == "Windows");
        }
    }

    #[test]
    fn mysql_discovers_without_postgres_and_preserves_its_own_draft() {
        let mut form = saved_form();
        form.change_engine(Engine::MySql);
        assert_eq!(form.port, "3306");
        assert!(!form.using_saved_password());
        form.profile.host = "localhost".into();
        form.profile.user = "user".into();
        form.profile.show_all_databases = true;
        form.password = "mysql-password".into();
        assert_eq!(form.validated().unwrap().database, "information_schema");
        form.profile.database = "Loja".into();
        form.profile.mysql_cert_file = std::env::temp_dir()
            .join("client.pem")
            .display()
            .to_string();
        assert!(form.validated().is_err());
        form.profile.mysql_key_file = std::env::temp_dir().join("key.pem").display().to_string();
        let p = form.validated().unwrap();
        assert!(p.schema.is_empty());
        form.change_engine(Engine::Oracle);
        assert!(form.password.is_empty() && form.profile.mysql_key_file.is_empty());
        form.change_engine(Engine::PostgreSql);
        assert!(form.using_saved_password());
        form.change_engine(Engine::MySql);
        assert_eq!(form.password, "mysql-password");
        assert_eq!(form.validated().unwrap(), p);
        form.set_tls(TlsMode::Require);
        assert!(form.validated().is_err());
    }

    #[test]
    fn change_of_provider_never_reuses_secrets_or_postgres_options() {
        let mut form = ConnectionForm::new(
            Profile {
                database: "prod".into(),
                host: "db".into(),
                user: "dev".into(),
                show_all_databases: true,
                credential_id: Some("pg-key".into()),
                ..Profile::default()
            },
            true,
        );
        assert!(form.using_saved_password());
        form.password = "typed".into();
        form.change_engine(Engine::Oracle);
        assert!(form.password.is_empty() && !form.using_saved_password());
        assert_eq!(form.port, "1521");
        assert!(form.validated().is_err());
        form.profile.host = "db".into();
        form.profile.database = "prod".into();
        form.profile.user = "dev".into();
        form.port = "5432".into();
        let oracle = form.validated().unwrap();
        assert_eq!(oracle.engine, Engine::Oracle);
        assert!(!oracle.show_all_databases && oracle.credential_id.is_none());
        assert_eq!(oracle.tls, TlsMode::VerifyFull);
    }

    #[test]
    fn returning_to_a_provider_restores_its_in_progress_fields() {
        let mut form = saved_form();
        form.profile.name = "Minha conexão".into();
        form.profile.host = "postgres.example.org".into();
        form.profile.schema = "interno".into();
        form.profile.production = true;
        form.profile.autocommit = false;
        form.profile.show_all_databases = true;
        form.set_tls(TlsMode::Require);
        form.port = "54321".into();
        form.password = "postgres-password".into();
        form.remember_password = true;
        form.show_password = true;
        form.available_databases = Some(vec!["loja".into()]);
        form.status = Some(Ok("Testado".into()));
        let postgres = form.profile.clone();

        form.change_engine(Engine::Oracle);
        assert!(form.password.is_empty() && !form.remember_password);
        assert!(form.profile.production && !form.profile.autocommit);
        form.profile.host = "oracle.example.org".into();
        form.profile.database = "ORCL".into();
        form.oracle_options(true, true);
        form.set_tls(TlsMode::Disable);
        form.port.clear();
        form.password = "oracle-password".into();
        let oracle = form.profile.clone();

        form.change_engine(Engine::PostgreSql);
        assert_eq!(form.profile, postgres);
        assert_eq!(form.port, "54321");
        assert_eq!(form.password, "postgres-password");
        assert!(form.remember_password && !form.show_password);
        assert!(form.available_databases.is_none() && form.status.is_none());

        form.change_engine(Engine::Oracle);
        assert_eq!(form.profile, oracle);
        assert!(form.port.is_empty());
        assert_eq!(form.password, "oracle-password");
        assert!(form.validated().unwrap_err().contains("porta"));
    }

    fn oracle_login() -> ConnectionForm {
        ConnectionForm::new(
            Profile {
                engine: Engine::Oracle,
                host: "db.example.invalid".into(),
                port: 1521,
                database: "ORCL".into(),
                user: "app".into(),
                credential_id: Some("native".into()),
                ca_file: "internal.pem".into(),
                ..Default::default()
            },
            true,
        )
    }

    #[test]
    fn oracle_10g_opt_in_never_reuses_a_password_from_another_policy() {
        let mut form = oracle_login();
        assert!(!form.profile.oracle_allow_10g && form.using_saved_password());
        form.password = "typed".into();
        form.status = Some(Ok("Conectado".into()));
        form.set_oracle_allow_10g(true);
        assert!(form.password.is_empty() && form.status.is_none());
        assert!(!form.using_saved_password());
        assert!(form.validated().unwrap_err().contains("Digite a senha"));
        form.password = "confirmed".into();
        let mut profile = form.validated().unwrap();
        assert!(profile.oracle_allow_10g && profile.credential_id.is_none());
        profile.credential_id = Some("opt-in".into());
        let mut reopened = ConnectionForm::new(profile, true);
        assert!(reopened.using_saved_password());
        assert!(reopened.validated().unwrap().oracle_allow_10g);
        reopened.set_oracle_allow_10g(false);
        assert!(!reopened.using_saved_password());
        assert!(reopened.validated().unwrap().credential_id.is_none());
        form.set_oracle_allow_10g(false);
        assert!(form.password.is_empty() && form.using_saved_password());
    }

    #[test]
    fn oracle_10g_requires_native_tcps_and_does_not_follow_destination_changes() {
        let mut form = oracle_login();
        for mode in [TlsMode::Disable, TlsMode::Require] {
            form.set_oracle_allow_10g(true);
            assert!(form.profile.oracle_allow_10g);
            form.set_tls(mode);
            assert!(!form.profile.oracle_allow_10g);
            form.set_oracle_allow_10g(true);
            assert!(!form.profile.oracle_allow_10g);
            form.set_tls(TlsMode::VerifyFull);
            assert!(!form.profile.oracle_allow_10g);
        }
        form.set_oracle_allow_10g(true);
        form.set_ca_file("another.pem".into());
        assert!(!form.profile.oracle_allow_10g);
        form.set_oracle_allow_10g(true);
        form.oracle_options(false, true);
        assert!(!form.profile.oracle_allow_10g);
        form.set_oracle_allow_10g(true);
        form.oracle_options(true, true);
        form.set_oracle_allow_10g(true);
        assert!(!form.profile.oracle_allow_10g);
        form.oracle_options(false, true);
        assert!(!form.profile.oracle_allow_10g);
        form.set_oracle_allow_10g(true);
        form.change_engine(Engine::PostgreSql);
        form.set_oracle_allow_10g(true);
        assert!(!form.profile.oracle_allow_10g);
    }

    #[test]
    fn oracle_10g_checkbox_is_visible_only_for_native_verified_tcps() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let visible = |form: &mut ConnectionForm| {
            let frame = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(520.);
                form.tls_fields(ui, &mut None);
            });
            let shown = frame.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("10G (0x939)"))
            });
            frame.drop_without_applying_deltas();
            shown
        };
        let mut form = oracle_login();
        assert!(visible(&mut form));
        form.set_tls(TlsMode::Disable);
        assert!(!visible(&mut form));
        form.oracle_options(true, false);
        assert!(!visible(&mut form));
        form.change_engine(Engine::PostgreSql);
        assert!(!visible(&mut form));
    }

    #[test]
    fn switching_sid_and_driver_never_downgrades_or_forwards_a_secret() {
        let mut form = oracle_login();
        form.password = "typed".into();
        form.oracle_options(false, true);
        assert!(form.password.is_empty() && !form.using_saved_password());
        let sid = form.validated().unwrap();
        assert!(sid.oracle_sid && !sid.oracle_legacy);
        assert_eq!(sid.tls, TlsMode::VerifyFull);
        form.oracle_options(true, true);
        assert!(form.validated().unwrap_err().contains("TCP"));
        form.set_tls(TlsMode::Disable);
        let legacy = form.validated().unwrap();
        assert!(legacy.oracle_sid && legacy.oracle_legacy && legacy.ca_file.is_empty());
        assert!(legacy.oracle_client_dir.is_empty() && legacy.credential_id.is_none());
        form.password = "typed".into();
        form.set_oracle_client_dir("relative".into());
        assert!(form.password.is_empty());
        assert!(form.validated().unwrap_err().contains("absoluto"));
        form.set_oracle_client_dir(r"\\server\share".into());
        assert!(form.validated().unwrap_err().contains("local"));
        let dir = std::env::temp_dir().join("dbear-oci");
        form.set_oracle_client_dir(format!("  {}  ", dir.display()));
        assert_eq!(
            form.validated().unwrap().oracle_client_dir,
            dir.to_string_lossy()
        );
        form.oracle_options(false, false);
        let restored = form.validated().unwrap();
        assert!(restored.oracle_client_dir.is_empty());
        assert_eq!(restored.tls, TlsMode::VerifyFull);
        assert_eq!(restored.ca_file, "internal.pem");
        assert_eq!(restored.credential_id.as_deref(), Some("native"));
    }

    #[test]
    fn saved_legacy_client_binding_and_sid_are_reversible() {
        let mut profile = oracle_login().validated().unwrap();
        profile.oracle_legacy = true;
        profile.oracle_sid = true;
        profile.oracle_client_dir.clear();
        profile.tls = TlsMode::Disable;
        profile.ca_file.clear();
        let mut form = ConnectionForm::new(profile, true);
        assert!(form.using_saved_password());
        form.set_oracle_client_dir(r"C:\Oracle\client".into());
        assert!(!form.using_saved_password());
        form.set_oracle_client_dir(String::new());
        assert!(form.using_saved_password());
        form.oracle_options(true, false);
        assert!(!form.using_saved_password());
        form.oracle_options(true, true);
        assert!(form.using_saved_password());
        form.oracle_options(false, true);
        assert_eq!(form.validated().unwrap().tls, TlsMode::VerifyFull);
        assert!(!form.using_saved_password());
        form.profile.database.clear();
        assert!(form.validated().unwrap_err().contains("SID"));
    }

    #[test]
    fn oracle_connection_fits_in_two_columns_without_scrolling() {
        use egui::{Pos2, RawInput, Rect, Shape};

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280., 660.));
        let mut form = ConnectionForm::new(
            Profile {
                engine: Engine::Oracle,
                port: Engine::Oracle.default_port(),
                ..Default::default()
            },
            true,
        );
        let mut render = || {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    form.show(ui.ctx(), false, OracleClientSetup::default());
                },
            )
        };
        render().drop_without_applying_deltas();
        let mut frame = render();
        frame.textures_delta.clear();
        let position = |label: &str| {
            frame
                .shapes
                .iter()
                .find_map(|s| {
                    let Shape::Text(text) = &s.shape else {
                        return None;
                    };
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    (text.galley.text() == label
                        && s.clip_rect.intersect(screen).contains_rect(rect))
                    .then_some(rect.min)
                })
                .unwrap_or_else(|| panic!("campo fora da área visível: {label}"))
        };
        let name = position("Nome da conexão");
        let service = position("Serviço (Service Name)");
        let ca = position("Certificado CA opcional");
        let wallet = position("Pasta Oracle Wallet (opcional)");
        assert!(name.x < service.x && (name.y - service.y).abs() < 2.);
        assert!(ca.x < wallet.x && (ca.y - wallet.y).abs() < 2.);
        assert!(position("Somente leitura na IDE").y < position("Conectar").y);
    }

    #[test]
    fn small_window_keeps_oracle_legacy_controls_and_actions_reachable() {
        use egui::{Pos2, RawInput, Rect, Shape};
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 550.));
        let mut form = oracle_login();
        form.oracle_options(true, true);
        form.focus = false;
        let mut render = || {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    form.show(ui.ctx(), false, OracleClientSetup::default());
                },
            )
        };
        render().drop_without_applying_deltas();
        let mut frame = render();
        frame.textures_delta.clear();
        let visible = |label: &str| {
            frame.shapes.iter().any(|s| {
                let Shape::Text(t) = &s.shape else {
                    return false;
                };
                t.galley.text() == label
                    && s.clip_rect
                        .intersect(screen)
                        .contains_rect(Rect::from_min_size(t.pos, t.galley.size()))
            })
        };
        for label in [
            "Driver Oracle",
            "Legado (OCI)",
            "SID",
            "Pasta do cliente Oracle (opcional)",
            "Conectar por TCP sem TCPS",
            "Testar",
            "Conectar",
        ] {
            assert!(visible(label), "{label}");
        }
        assert!(!visible("Verificar certificado e host"));
    }

    #[test]
    fn small_window_keeps_feedback_and_actions_visible_while_scrolling_the_form() {
        use egui::{Event, MouseWheelUnit, Pos2, RawInput, Rect, Shape};

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 550.));
        let mut form = ConnectionForm::new(Profile::default(), true);
        let message = "Informe os dados da conexão.";
        form.status = Some(Err(message.into()));
        let mut render = |events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    form.show(ui.ctx(), false, OracleClientSetup::default());
                },
            )
        };
        let visible = |out: &egui::FullOutput, label| {
            out.shapes.iter().any(|s| {
                let Shape::Text(t) = &s.shape else {
                    return false;
                };
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                t.galley.text() == label && s.clip_rect.intersect(screen).contains_rect(rect)
            })
        };
        render(vec![]).drop_without_applying_deltas();
        let first = render(vec![]);
        for label in ["Nome da conexão", message, "Cancelar", "Testar", "Conectar"] {
            assert!(visible(&first, label), "{label}");
        }
        first.drop_without_applying_deltas();

        let mut at_bottom = false;
        for _ in 0..24 {
            let out = render(vec![
                Event::PointerMoved(screen.center()),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    source: egui::MouseWheelSource::Unknown,
                    delta: vec2(0., -100.),
                    modifiers: Default::default(),
                    phase: egui::TouchPhase::Move,
                },
            ]);
            at_bottom = visible(&out, "Salvar perfil") && visible(&out, "Autocommit");
            assert!(visible(&out, message) && visible(&out, "Conectar"));
            out.drop_without_applying_deltas();
            if at_bottom {
                break;
            }
        }
        assert!(at_bottom);
    }

    #[test]
    fn distinguishes_a_ca_used_as_server_from_an_untrusted_issuer() {
        let prefix =
            "Falha no PostgreSQL. error performing TLS handshake: invalid peer certificate: ";
        let ca_as_server = format!("{prefix}Other(OtherError(CaUsedAsEndEntity))");
        assert!(
            certificate_hint(&ca_as_server)
                .unwrap()
                .contains("CA:FALSE")
        );
        assert!(
            certificate_hint(&format!("{prefix}UnknownIssuer"))
                .unwrap()
                .contains("PEM")
        );
        assert!(certificate_hint(&format!("{prefix}NotValidForName")).is_none());
        assert!(certificate_hint("[28P01] FATAL: password authentication failed").is_none());
    }

    #[test]
    fn new_profiles_do_not_save_passwords_by_default() {
        let form = ConnectionForm::new(Profile::default(), true);
        assert!(!form.remember_password);
        assert!(!form.using_saved_password());
    }

    #[test]
    fn discovery_defaults_only_an_unspecified_database_to_postgres() {
        let mut form = ConnectionForm::new(
            Profile {
                host: "localhost".into(),
                user: "leitor".into(),
                ..Default::default()
            },
            true,
        );
        assert!(form.validated().is_err());
        form.profile.show_all_databases = true;
        assert_eq!(form.validated().unwrap().database, "postgres");
        form.profile.database = "Loja Sul".into();
        assert_eq!(form.validated().unwrap().database, "Loja Sul");
    }

    #[test]
    fn hba_rejection_is_distinct_from_password_failure() {
        assert!(hba_rejection(
            "[28000] FATAL: pg_hba.conf rejects connection for host, no encryption"
        ));
        assert!(!hba_rejection(
            "[28P01] FATAL: password authentication failed"
        ));
    }

    fn saved_form() -> ConnectionForm {
        ConnectionForm::new(
            Profile {
                host: "db.example.org".into(),
                database: "loja".into(),
                user: "teste".into(),
                credential_id: Some("ref".into()),
                ca_file: "root.pem".into(),
                ..Default::default()
            },
            true,
        )
    }

    #[test]
    fn require_is_explicit_and_does_not_reuse_a_verified_password_or_ca() {
        let mut form = saved_form();
        form.status = Some(Err("certificate error".into()));
        form.set_tls(TlsMode::Require);
        let profile = form.validated().unwrap();
        assert_eq!(profile.tls, TlsMode::Require);
        assert!(profile.credential_id.is_none() && !form.using_saved_password());
        assert!(profile.ca_file.is_empty() && form.status.is_none());
        form.set_tls(TlsMode::VerifyFull);
        assert!(form.remember_password);
        assert!(form.using_saved_password());
        assert_eq!(form.validated().unwrap().ca_file, "root.pem");
    }

    #[test]
    fn reversible_edits_restore_only_the_matching_credential() {
        let mut form = saved_form();
        form.profile.name = "Novo nome".into();
        assert!(form.using_saved_password());
        assert!(form.password.is_empty());
        form.profile.host.push('x');
        assert!(form.validated().unwrap().credential_id.is_none());
        form.profile.host.pop();
        form.port = "5433".into();
        assert!(!form.using_saved_password());
        form.port = "5432".into();
        form.profile.database.push('x');
        assert!(!form.using_saved_password());
        form.profile.database.pop();
        form.profile.user.push('x');
        assert!(!form.using_saved_password());
        form.profile.user.pop();
        form.profile.ca_file.push('x');
        assert!(!form.using_saved_password());
        form.profile.ca_file.pop();
        assert_eq!(
            form.validated().unwrap().credential_id.as_deref(),
            Some("ref")
        );
        form.password = "replacement".into();
        assert!(!form.using_saved_password());
        form.password.clear();
        assert!(form.using_saved_password());
        form.saved_password_unavailable("indisponível".into());
        assert!(!form.using_saved_password());
        assert!(form.validated().unwrap().credential_id.is_none());
        assert!(form.remember_password);
    }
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
