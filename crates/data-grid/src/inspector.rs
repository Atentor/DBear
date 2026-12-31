//! Operations here act only on a fully loaded cell, never on a page of
//! the preview nor on a deferred Oracle LOB marker.
use super::{PAGE_BYTES, Ui};
use std::{
    fs::File,
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};

#[derive(Default)]
pub(super) struct Inspector {
    search: String,
    offset: usize,
    status: Option<Result<String, String>>,
    job: Option<mpsc::Receiver<Result<String, String>>>,
}

enum Task {
    Check(Kind),
    Compare(PathBuf),
    Save(PathBuf, bool),
}

#[derive(Clone, Copy)]
enum Kind {
    Json,
    Xml,
    Hex,
}

pub(super) fn pending(value: &str) -> bool {
    [
        "[BLOB não carregado · ",
        "[CLOB não carregado · ",
        "[NCLOB não carregado · ",
    ]
    .iter()
    .any(|p| value.starts_with(p) && value.ends_with(']'))
}

impl Inspector {
    pub(super) fn show(&mut self, ui: &mut Ui, value: Option<&str>, page: &mut usize) {
        let Some(value) = value else {
            ui.weak("Valor SQL NULL");
            return;
        };
        if pending(value) {
            ui.weak("Carregue o LOB antes de inspecionar ou salvar.");
            return;
        }
        let mut task = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} bytes UTF-8", value.len()));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Buscar no valor")
                        .desired_width(190.),
                )
                .changed()
            {
                self.offset = 0;
            }
            if ui
                .add_enabled(
                    !self.search.is_empty(),
                    egui::Button::new("Próxima ocorrência"),
                )
                .clicked()
            {
                let offset = self.offset.min(value.len());
                let found = value[offset..]
                    .find(&self.search)
                    .map(|i| i + offset)
                    .or_else(|| value.find(&self.search));
                self.status = Some(if let Some(i) = found {
                    self.offset = i + self.search.len();
                    *page = i / PAGE_BYTES;
                    let from = value.ceil_char_boundary(i.saturating_sub(25));
                    let to = value
                        .floor_char_boundary((i + self.search.len().min(45) + 25).min(value.len()));
                    Ok(format!("Byte {} · …{}…", i + 1, &value[from..to]))
                } else {
                    Err("Texto não encontrado.".into())
                });
            }
        });
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (label, kind) in [
                    ("Validar JSON", Kind::Json),
                    ("Verificar XML", Kind::Xml),
                    ("Validar hex", Kind::Hex),
                ] {
                    if ui.button(label).clicked() {
                        task = Some(Task::Check(kind));
                    }
                }
                if ui.button("Comparar com arquivo").clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_file()
                {
                    task = Some(Task::Compare(p));
                }
                for (label, name, binary) in [
                    ("Salvar texto", "valor.txt", false),
                    ("Salvar hex como binário", "valor.bin", true),
                ] {
                    if ui.button(label).clicked()
                        && let Some(p) = rfd::FileDialog::new().set_file_name(name).save_file()
                    {
                        task = Some(Task::Save(p, binary));
                    }
                }
            });
        });
        if let Some(task) = task {
            let value = value.to_owned();
            let (tx, rx) = mpsc::channel();
            let ctx = ui.ctx().clone();
            self.status = None;
            match std::thread::Builder::new()
                .name("dbear-cell".into())
                .spawn(move || {
                    let outcome = match task {
                        Task::Check(kind) => validate(&value, kind),
                        Task::Compare(path) => compare(&path, &value),
                        Task::Save(path, binary) => save(&path, &value, binary),
                    };
                    if tx.send(outcome).is_ok() {
                        ctx.request_repaint();
                    }
                }) {
                Ok(_) => self.job = Some(rx),
                Err(e) => self.status = Some(Err(e.to_string())),
            }
        }
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok(status) => {
                    self.status = Some(status);
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.status = Some(Err("Operação interrompida.".into()));
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label("Processando conteúdo…");
                }
            }
        }
        if let Some(status) = &self.status {
            match status {
                Ok(text) => {
                    ui.label(text);
                }
                Err(text) => {
                    ui.colored_label(ui::palette(ui).danger, text);
                }
            }
        }
    }
}

fn validate(text: &str, kind: Kind) -> Result<String, String> {
    match kind {
        Kind::Json => serde_json::from_str::<&serde_json::value::RawValue>(text)
            .map(|_| "JSON válido.".to_string())
            .map_err(|e| format!("JSON inválido · linha {}, coluna {}.", e.line(), e.column())),
        Kind::Xml => validate_xml(text)
            .map(|_| "XML com raiz e marcações balanceadas. Sem validação de esquema.".into()),
        Kind::Hex => decode(text, &mut std::io::sink())
            .map(|bytes| format!("Hexadecimal válido · {bytes} bytes.")),
    }
}

pub(super) fn editor_check(value: &str, ty: &str) -> Result<String, String> {
    let trimmed = value.trim_start();
    let kind = match ty.to_ascii_lowercase().as_str() {
        "blob" | "raw" | "bytea" => Kind::Hex,
        "xml" | "xmltype" => Kind::Xml,
        "json" | "jsonb" => Kind::Json,
        _ if trimmed.starts_with('<') => Kind::Xml,
        _ if trimmed.starts_with(['[', '{']) => Kind::Json,
        _ if trimmed.starts_with("0x") || trimmed.starts_with("\\x") => Kind::Hex,
        _ => {
            return if value.contains('\0') {
                Err("O texto contém um caractere nulo.".into())
            } else {
                Ok("Texto UTF-8 sem caracteres nulos.".into())
            };
        }
    };
    validate(value, kind)
}

fn validate_xml(value: &str) -> Result<(), String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(value);
    let mut depth = 0usize;
    let mut roots = 0;
    let mut declaration = false;
    reader.config_mut().check_comments = true;
    let invalid = || "XML inválido. Confira a raiz, os atributos e as tags.".to_string();
    loop {
        let event = reader
            .read_event()
            .map_err(|_| format!("XML inválido no byte {}.", reader.error_position()))?;
        match &event {
            Event::Start(tag) | Event::Empty(tag) => {
                if depth == 0 {
                    roots += 1;
                }
                if roots > 1 || depth > 2048 || tag.name().as_ref().is_empty() {
                    return Err(invalid());
                }
                for attr in tag.attributes() {
                    let attr = attr.map_err(|_| invalid())?;
                    attr.decoded_and_normalized_value(
                        quick_xml::XmlVersion::Implicit1_0,
                        reader.decoder(),
                    )
                    .map_err(|_| invalid())?;
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => depth = depth.checked_sub(1).ok_or_else(invalid)?,
            Event::Text(text)
                if depth == 0 && !text.as_ref().iter().all(u8::is_ascii_whitespace) =>
            {
                return Err(invalid());
            }
            Event::CData(_) if depth == 0 => return Err(invalid()),
            Event::GeneralRef(name) => {
                if depth == 0 {
                    return Err(invalid());
                }
                let entity = name.decode().map_err(|_| invalid())?;
                quick_xml::escape::unescape(&format!("&{entity};")).map_err(|_| invalid())?;
            }
            Event::DocType(_) => {
                return Err("XML com DTD não é processado pelo visualizador.".into());
            }
            Event::Decl(_) if declaration || roots != 0 => return Err(invalid()),
            Event::Decl(_) => declaration = true,
            Event::Eof => break,
            _ => {}
        }
    }
    if depth != 0 || roots != 1 {
        return Err(invalid());
    }
    Ok(())
}

fn decode(text: &str, out: &mut impl Write) -> Result<usize, String> {
    let hex = text
        .strip_prefix("\\x")
        .or_else(|| text.strip_prefix("0x"))
        .unwrap_or(text);
    if !hex.len().is_multiple_of(2) {
        return Err("Hexadecimal incompleto.".into());
    }
    let digit = |b: u8| {
        (b as char)
            .to_digit(16)
            .ok_or("Caractere hexadecimal inválido.")
    };
    let mut buf = [0; 32768];
    for chunk in hex.as_bytes().chunks(2 * buf.len()) {
        for (pair, b) in chunk.as_chunks::<2>().0.iter().zip(&mut buf) {
            *b = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
        }
        out.write_all(&buf[..chunk.len() / 2])
            .map_err(|e| e.to_string())?;
    }
    Ok(hex.len() / 2)
}

fn save(path: &Path, value: &str, binary: bool) -> Result<String, String> {
    if pending(value) {
        return Err("LOB não carregado.".into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))
        .map_err(|e| e.to_string())?;
    let mut out = BufWriter::with_capacity(64 * 1024, &mut tmp);
    let bytes = if binary {
        decode(value, &mut out)?
    } else {
        for page in value.as_bytes().chunks(64 * 1024) {
            out.write_all(page).map_err(|e| e.to_string())?;
        }
        value.len()
    };
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(format!("{bytes} bytes salvos."))
}

fn compare(path: &Path, value: &str) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = [0; 64 * 1024];
    let mut offset = 0;
    for page in value.as_bytes().chunks(buf.len()) {
        let mut n = 0;
        while n < page.len() {
            let read = file
                .read(&mut buf[n..page.len()])
                .map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            n += read;
        }
        if let Some(i) = page.iter().zip(&buf[..n]).position(|(a, b)| a != b) {
            return Ok(format!(
                "Primeira diferença no byte {} · célula {:02X}, arquivo {:02X}.",
                offset + i + 1,
                page[i],
                buf[i]
            ));
        }
        offset += n;
        if n != page.len() {
            return Ok(format!(
                "O arquivo termina no byte {offset}. O valor é maior."
            ));
        }
    }
    if file.read(&mut buf[..1]).map_err(|e| e.to_string())? != 0 {
        return Ok(format!(
            "O arquivo tem dados após os {offset} bytes da célula."
        ));
    }
    Ok("Arquivo idêntico ao texto UTF-8 da célula.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xml_and_hex_refuse_incomplete_values() {
        for bad in [
            "<a>",
            "<a/><b/>",
            "<a>&bad;</a>",
            "<x a='a' a='b'/>",
            "<!DOCTYPE a><a/>",
        ] {
            assert!(validate_xml(bad).is_err(), "{bad}");
        }
        validate_xml("<a><b key='ação'>a &amp; b</b></a>").unwrap();
        assert!(decode("0xABC", &mut Vec::new()).is_err());
    }
    #[test]
    fn whole_value_save_is_atomic_across_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cell");
        let original = "ação".repeat(150_000);
        save(&path, &original, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(save(&path, "0XFF!!", true).is_err());
        assert!(save(&path, "[BLOB não carregado · 2 bytes]", false).is_err());
        assert!(compare(&path, &original).unwrap().contains("idêntico"));
        save(&path, "\\x00fF", true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), [0, 255]);
    }
}
