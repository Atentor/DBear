//! Import only information representable by a direct DBear profile. Never
//! follow IFILE, take a wallet path from the file or pass raw TNS to a driver.
use super::*;
use std::{collections::BTreeMap, io::Read, path::Path};

const LIMIT: u64 = 1_048_576;
const INVALID: &str = "Formato de tnsnames.ora inválido ou não suportado.";
const UNSUPPORTED: &str = "O alias exige opções não representáveis no perfil direto.";

#[derive(Clone)]
pub(super) struct Alias {
    name: String,
    destination: Result<Destination, &'static str>,
}

#[derive(Clone)]
struct Destination {
    host: String,
    port: u16,
    service: String,
    sid: bool,
    tls: TlsMode,
}

struct Fields<'a> {
    values: BTreeMap<String, &'a str>,
    unsupported: bool,
}

fn word(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_-.$#".contains(&x))
}

fn read_entry<'a>(
    input: &mut &'a str,
    path: &str,
    depth: usize,
    fields: &mut Fields<'a>,
) -> Result<(), &'static str> {
    if depth > 6 {
        return Err(INVALID);
    }
    let (key, rest) = input
        .strip_prefix('(')
        .and_then(|s| s.split_once('='))
        .ok_or(INVALID)?;
    let key = key.trim();
    if !word(key) {
        return Err(INVALID);
    }
    let path = format!("{path}/{}", key.to_ascii_uppercase());
    *input = rest.trim_start();
    if input.starts_with('(') {
        while input.starts_with('(') {
            read_entry(input, &path, depth + 1, fields)?;
        }
    } else {
        let (value, rest) = input.split_once(')').ok_or(INVALID)?;
        if value.contains(['(', '=']) {
            return Err(INVALID);
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|x| x.strip_suffix('"'))
            .unwrap_or(value);
        if fields.values.insert(path, value).is_some() {
            fields.unsupported = true;
        }
        *input = rest.trim_start();
        return Ok(());
    }
    *input = input.strip_prefix(')').ok_or(INVALID)?.trim_start();
    Ok(())
}

fn destination(mut fields: Fields<'_>) -> Result<Destination, &'static str> {
    if fields.unsupported {
        return Err(UNSUPPORTED);
    }
    let values = &mut fields.values;
    let protocol = values
        .remove("/DESCRIPTION/ADDRESS/PROTOCOL")
        .ok_or(UNSUPPORTED)?;
    let tls = match protocol.to_ascii_uppercase().as_str() {
        "TCPS" => TlsMode::VerifyFull,
        "TCP" => TlsMode::Disable,
        _ => return Err(UNSUPPORTED),
    };
    if let Some(v) = values.remove("/DESCRIPTION/SECURITY/SSL_SERVER_DN_MATCH")
        && (tls != TlsMode::VerifyFull
            || !matches!(v.to_ascii_uppercase().as_str(), "YES" | "ON" | "TRUE"))
    {
        return Err(UNSUPPORTED);
    }
    let host = values
        .remove("/DESCRIPTION/ADDRESS/HOST")
        .ok_or(UNSUPPORTED)?;
    if !word(host) && host.parse::<std::net::Ipv6Addr>().is_err() {
        return Err(INVALID);
    }
    let port = values
        .remove("/DESCRIPTION/ADDRESS/PORT")
        .and_then(|x| x.parse::<u16>().ok())
        .filter(|x| *x > 0)
        .ok_or(INVALID)?;
    let (service, sid) =
        if let Some(value) = values.remove("/DESCRIPTION/CONNECT_DATA/SERVICE_NAME") {
            (value, false)
        } else {
            (
                values
                    .remove("/DESCRIPTION/CONNECT_DATA/SID")
                    .ok_or(UNSUPPORTED)?,
                true,
            )
        };
    if !values.is_empty() || !word(service) {
        return Err(UNSUPPORTED);
    }
    Ok(Destination {
        host: host.into(),
        port,
        service: service.into(),
        sid,
        tls,
    })
}

fn aliases(text: &str) -> Result<Vec<Alias>, &'static str> {
    let text = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| {
            let line = line.trim();
            if line.starts_with('#') {
                ""
            } else {
                line.split_once(" #").map_or(line, |(s, _)| s)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut input = text.trim();
    let mut out = BTreeMap::new();
    while !input.is_empty() {
        let (names, rest) = input.split_once('=').ok_or(INVALID)?;
        input = rest.trim_start();
        let mut fields = Fields {
            values: BTreeMap::new(),
            unsupported: false,
        };
        read_entry(&mut input, "", 0, &mut fields)?;
        let destination = destination(fields);
        for name in names.split(',').map(str::trim) {
            if !word(name) || out.len() >= 2048 || name.eq_ignore_ascii_case("IFILE") {
                return Err(INVALID);
            }
            let alias = Alias {
                name: name.to_owned(),
                destination: destination.clone(),
            };
            if out.insert(name.to_ascii_uppercase(), alias).is_some() {
                return Err("Alias TNS duplicado. Confira o arquivo.");
            }
        }
    }
    if out.is_empty() {
        return Err("O arquivo não possui aliases TNS.");
    }
    Ok(out.into_values().collect())
}

fn read_file(path: &Path) -> Result<Vec<Alias>, String> {
    if !path.is_absolute()
        || path.to_string_lossy().replace('/', "\\").starts_with(r"\\")
        || !path.is_file()
    {
        return Err("Escolha o arquivo tnsnames.ora em uma pasta local.".into());
    }
    let mut text = Zeroizing::new(String::new());
    std::fs::File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_string(&mut text))
        .map_err(|e| format!("Falha ao ler tnsnames.ora em UTF-8. {e}"))?;
    if text.len() as u64 > LIMIT {
        return Err("Arquivo tnsnames.ora acima de 1 MiB.".into());
    }
    aliases(&text).map_err(Into::into)
}

impl ConnectionForm {
    pub fn import_oracle_tns(&mut self, path: &Path) {
        self.aliases.clear();
        self.status = match read_file(path) {
            Ok(list) => {
                self.aliases = list;
                None
            }
            Err(message) => Some(Err(message)),
        };
    }

    fn apply_alias(&mut self, alias: Alias) -> Result<(), String> {
        let dest = alias.destination?;
        if self.profile.engine != Engine::Oracle
            || (self.profile.oracle_legacy && dest.tls != TlsMode::Disable)
        {
            return Err("O alias TCPS exige o driver Oracle nativo.".into());
        }
        if self.profile.tls != dest.tls {
            return Err("O protocolo do alias difere do perfil. Revise a opção de segurança antes de selecionar o alias.".into());
        }
        self.clear_destination();
        self.profile.oracle_wallet_dir.clear();
        self.profile.host = dest.host;
        self.port = dest.port.to_string();
        self.profile.database = dest.service;
        self.profile.oracle_sid = dest.sid;
        if self.profile.name.trim().is_empty() {
            self.profile.name = alias.name;
        }
        self.aliases.clear();
        Ok(())
    }

    pub(super) fn tns_fields(&mut self, ui: &mut Ui, act: &mut Option<ConnectAction>) {
        ui.horizontal_wrapped(|ui|{
            if action(ui,Icon::FolderOpen,"Importar tnsnames.ora",Kind::Plain)
                .on_hover_text("Copiar host, porta, serviço ou SID. Use um alias com endereço único e o mesmo protocolo do perfil.").clicked(){
                *act=Some(ConnectAction::PickOracleTns);
            }
            if self.aliases.is_empty(){return}
            let mut selected=None;
            egui::ComboBox::from_id_salt("oracle-alias")
                .selected_text("Escolher alias…")
                .show_ui(ui,|ui|{
                    for alias in &self.aliases {
                        let label=match &alias.destination{
                            Ok(dest)=>format!("{} · {} · {}:{} / {}",alias.name,if dest.tls==TlsMode::Disable{"TCP"}else{"TCPS"},dest.host,dest.port,dest.service),
                            Err(message)=>format!("{} · {message}",alias.name),
                        };
                        if ui.add_enabled(alias.destination.is_ok(),egui::Button::selectable(false,label)).clicked(){
                            selected=Some(alias.clone());
                        }
                    }
                });
            if let Some(alias)=selected && let Err(err)=self.apply_alias(alias) {self.status=Some(Err(err));}
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TNS: &str = r#"# Demo
        DEV, DEV.example = (description =
            (address=(host="db.lan")(protocol=tcp)(port=1521))
            (connect_data=(sid=XE)))
        PROD=(DESCRIPTION=(ADDRESS=(PROTOCOL=TCPS)(HOST=prod)(PORT=1522))
            (CONNECT_DATA=(SERVICE_NAME=prod.lan))(SECURITY=(SSL_SERVER_DN_MATCH=YES)))"#;
    #[test]
    fn imports_endpoint_only_after_transport_review() {
        let list = aliases(TNS).unwrap();
        assert_eq!(list.len(), 3);
        let mut form = ConnectionForm::new(
            Profile {
                engine: Engine::Oracle,
                oracle_allow_10g: true,
                oracle_wallet_dir: "test".into(),
                ..Default::default()
            },
            false,
        );
        form.password = "test".into();
        assert!(form.apply_alias(list[0].clone()).is_err());
        assert!(form.profile.host.is_empty() && form.profile.oracle_allow_10g);
        form.apply_alias(list[2].clone()).unwrap();
        assert_eq!(form.profile.database, "prod.lan");
        assert!(
            !form.profile.oracle_allow_10g
                && form.password.is_empty()
                && form.profile.oracle_wallet_dir.is_empty()
        );
        form.set_tls(TlsMode::Disable);
        form.apply_alias(list[0].clone()).unwrap();
        assert!(form.profile.oracle_sid && form.profile.host == "db.lan" && form.port == "1521");
    }

    #[test]
    fn does_not_flatten_unrepresentable_descriptors() {
        for text in [
            TNS.replace("YES", "NO"),
            TNS.replace("SSL_SERVER_DN_MATCH", "MY_WALLET_DIRECTORY"),
            TNS.replace("(HOST=prod)", "(HOST=a)(HOST=b)"),
            TNS.replace("HOST=prod", "HOST=a@b"),
        ] {
            assert!(aliases(&text).unwrap()[2].destination.is_err());
        }
        assert!(aliases("IFILE = config.ora").is_err());
        assert!(aliases(&format!("{TNS}\n{TNS}")).is_err());
    }
}
