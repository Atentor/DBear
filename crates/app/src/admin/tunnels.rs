//! Optional manual OpenSSH forwarding. Only an explicit click may spawn a
//! process. Neither profiles nor restored workspaces start network forwards.
use std::{
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Tunnels {
    form: Form,
    active: Vec<Forward>,
    status: Option<String>,
    closing: Option<u16>,
}
struct Form {
    host: String,
    user: String,
    port: u16,
    local: u16,
    destination: String,
    remote: u16,
    key: Option<PathBuf>,
}
impl Default for Form {
    fn default() -> Self {
        Self {
            host: String::new(),
            user: String::new(),
            port: 22,
            local: 15432,
            destination: String::new(),
            remote: 5432,
            key: None,
        }
    }
}
struct Forward {
    binding: String,
    local: u16,
    worker: Child,
    started: Instant,
}
impl Drop for Forward {
    fn drop(&mut self) {
        if !matches!(self.worker.try_wait(), Ok(Some(_))) {
            let _ = self.worker.kill();
            let _ = self.worker.wait();
        }
    }
}
fn host(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
impl Form {
    fn command(&self) -> Result<Command, String> {
        if !host(&self.host)
            || !host(&self.destination)
            || self.user.is_empty()
            || self.user.len() > 128
            || self.user.starts_with('-')
            || !self
                .user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
            || self.port == 0
            || self.local < 1024
            || self.remote == 0
        {
            return Err("Confira o usuário, as portas e os hosts DNS ou IPv4. A porta local deve ser pelo menos 1024.".into());
        }
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let system =
                std::env::var_os("SystemRoot").ok_or("Diretório do Windows indisponível.")?;
            let mut cmd = Command::new(PathBuf::from(system).join("System32/OpenSSH/ssh.exe"));
            cmd.creation_flags(0x08000000);
            cmd
        };
        #[cfg(unix)]
        let mut command = Command::new("/usr/bin/ssh");
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args([
                "-F",
                "none",
                "-N",
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ConnectTimeout=12",
                "-o",
                "ServerAliveInterval=20",
                "-o",
                "ServerAliveCountMax=3",
            ]);
        if let Some(key) = &self.key {
            if !key.is_file()
                || !key.is_absolute()
                || key.to_string_lossy().contains(['%', '\r', '\n'])
            {
                return Err("Escolha um arquivo de identidade local válido.".into());
            }
            command.args(["-o", "IdentitiesOnly=yes", "-i"]).arg(key);
        }
        command.args([
            "-p",
            &self.port.to_string(),
            "-l",
            &self.user,
            "-L",
            &format!(
                "127.0.0.1:{}:{}:{}",
                self.local, self.destination, self.remote
            ),
        ]);
        Ok(command)
    }
    fn launch(&self, mut command: Command) -> Result<Forward, String> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, self.local))
            .map_err(|_| "Porta local ocupada ou indisponível.")?;
        drop(socket);
        let worker = command
            .arg(&self.host)
            .spawn()
            .map_err(|e| format!("Não foi possível iniciar o cliente OpenSSH do sistema. {e}"))?;
        Ok(Forward {
            binding: format!(
                "127.0.0.1:{} → {}:{} via {}@{}:{}",
                self.local, self.destination, self.remote, self.user, self.host, self.port
            ),
            worker,
            local: self.local,
            started: Instant::now(),
        })
    }
}

impl Tunnels {
    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        self.active.retain_mut(|t|{
            if matches!(t.worker.try_wait(),Ok(None)){return true;}
            self.status=Some(format!("O encaminhamento na porta {} encerrou. Confira o bastion, a identidade, known_hosts e a porta.",t.local));
            false
        });
        ui.collapsing(format!("Túneis SSH ({})",self.active.len()),|ui|{
            ui.weak("OpenSSH do sistema · use uma chave já confiável em known_hosts e uma identidade local ou no agente. Não lê o arquivo config do SSH.");
            ui.horizontal_wrapped(|ui|{
                ui.label("Bastion");
                let f=&mut self.form;
                ui.add(egui::TextEdit::singleline(&mut f.host).hint_text("Host SSH").desired_width(150.));
                ui.add(egui::DragValue::new(&mut f.port).range(1..=65535));
                ui.add(egui::TextEdit::singleline(&mut f.user).hint_text("Usuário SSH").desired_width(120.));
                if let Some(path)=&f.key{
                    ui.label(path.file_name().unwrap_or_default().to_string_lossy().as_ref());
                    if ui.button("Remover identidade").clicked(){f.key=None;}
                }else if ui.button("Escolher identidade…").clicked(){f.key=rfd::FileDialog::new().pick_file();}
            });
            ui.horizontal_wrapped(|ui|{
                let f=&mut self.form;
                ui.label("127.0.0.1");
                ui.add(egui::DragValue::new(&mut f.local).range(1024..=65535));
                ui.label("→");
                ui.add(egui::TextEdit::singleline(&mut f.destination).hint_text("Host do banco no bastion").desired_width(195.));
                ui.add(egui::DragValue::new(&mut f.remote).range(1..=65535));
                if ui.button("Abrir túnel").clicked(){
                    match f.command().and_then(|cmd|f.launch(cmd)){
                        Err(e)=>self.status=Some(e),
                        Ok(t)=>{self.status=None;self.active.push(t);}
                    }
                }
            });
            ui.small("Conecte um perfil à porta local e confirme a identidade do banco. O TLS continua a validar o nome do perfil. Fechar o DBear interrompe os túneis e desconecta os clientes.");
            if let Some(message)=&self.status{ui.colored_label(ui::palette(ui).warning,message);}
            let mut stop=None;
            egui::ScrollArea::vertical().id_salt("ssh_forwards").max_height(95.).show(ui,|ui|{
                for tunnel in &self.active{
                    ui.horizontal_wrapped(|ui|{
                        ui.label(&tunnel.binding);
                        ui.weak(if tunnel.started.elapsed()<Duration::from_secs(2){"Iniciando…"}else{"Processo ativo"});
                        if self.closing==Some(tunnel.local){
                            if ui.button("Desconectar clientes e fechar").clicked(){stop=Some(tunnel.local);}
                            if ui.button("Voltar").clicked(){self.closing=None;}
                        }else if ui.button("Fechar túnel").clicked(){self.closing=Some(tunnel.local);}
                    });
                }
            });
            if let Some(port)=stop{self.active.retain(|t|t.local!=port);self.closing=None;}
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forwards_accept_only_one_loopback_endpoint() {
        let mut form = Form {
            host: "ssh.example.org".into(),
            destination: "db.example.org".into(),
            user: "dba".into(),
            ..Default::default()
        };
        let cmd = form.command().unwrap();
        let args = cmd
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>();
        for arg in [
            "StrictHostKeyChecking=yes",
            "BatchMode=yes",
            "127.0.0.1:15432:db.example.org:5432",
            "ExitOnForwardFailure=yes",
        ] {
            assert!(args.contains(&arg));
        }
        for bad in [
            "",
            "-x",
            "ab:12",
            "a%h",
            "a@b",
            "1.2.3.4 extra",
            "bad\nname",
        ] {
            form.host = bad.into();
            assert!(form.command().is_err());
        }
    }
    #[test]
    #[ignore = "Explicit local SSH fixture only"]
    fn loopback_with_pinned_host_and_temporary_identity() {
        use std::io::Read;
        let dir = PathBuf::from(std::env::var_os("DBEAR_SSH_FIXTURE").unwrap());
        assert!(dir.is_absolute());
        let local = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let form = Form {
            user: "postgres".into(),
            host: "127.0.0.1".into(),
            port: std::env::var("DBEAR_SSH_PORT").unwrap().parse().unwrap(),
            destination: "127.0.0.1".into(),
            remote: 22,
            local,
            key: Some(dir.join("key")),
        };
        let mut cmd = form.command().unwrap();
        cmd.stderr(Stdio::inherit()).arg("-o").arg(format!(
            "UserKnownHostsFile={}",
            dir.join("known_hosts").display()
        ));
        let mut tunnel = form.launch(cmd).unwrap();
        let addr = (Ipv4Addr::LOCALHOST, local);
        let mut tcp = loop {
            if let Ok(stream) =
                std::net::TcpStream::connect_timeout(&addr.into(), Duration::from_millis(100))
            {
                break stream;
            }
            assert!(
                tunnel.started.elapsed() < Duration::from_secs(15)
                    && tunnel.worker.try_wait().unwrap().is_none()
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        tcp.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let mut greeting = [0; 8];
        tcp.read_exact(&mut greeting).unwrap();
        assert_eq!(&greeting, b"SSH-2.0-");
        drop(tcp);
        drop(tunnel);
        assert!(
            std::net::TcpStream::connect_timeout(&addr.into(), Duration::from_millis(250)).is_err()
        );
    }
}
