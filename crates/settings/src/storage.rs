use super::*;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

type Document = Map<String, Value>;
pub(super) type LegacyKeys = BTreeMap<String, BTreeSet<String>>;
pub(super) const LEGACY_PARAMETERS: &str = "parameter_values";
pub(super) const PARAMETERS: &str = "protected_parameters";
pub(super) const LIBRARIES: &str = "sql_libraries";
pub(super) const HISTORY: &str = "operation_history";
pub(super) const PRIVATE_RECOVERY: &str = "private_recovery";
pub(super) const LEGACY_KEYS: &str = "imported_parameter_keys";
const PRIVATE_FIELDS: [&str; 4] = [PARAMETERS, LIBRARIES, HISTORY, PRIVATE_RECOVERY];

#[derive(Serialize)]
struct PublicSettings<'a> {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    setup_completed: bool,
    #[serde(skip_serializing_if = "Shortcuts::is_empty")]
    shortcuts: &'a Shortcuts,
    dark: bool,
    auto_indent: bool,
    auto_pairs: bool,
    fonts: FontPreferences,
    profiles: &'a [Profile],
    #[serde(skip_serializing_if = "Option::is_none")]
    postgres_bin: &'a Option<PathBuf>,
}

impl Settings {
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let public = read_document(path)?;
        let private = read_document(&private_path(path));
        let combined = PRIVATE_FIELDS.iter().any(|key| public.contains_key(*key));
        let legacy = public.contains_key(LEGACY_PARAMETERS)
            || cfg!(unix)
                && private.as_ref().is_ok_and(|doc| {
                    [PARAMETERS, LIBRARIES]
                        .iter()
                        .any(|key| doc.get(*key).is_some_and(Value::is_object))
                });
        if private.is_ok() && (combined || legacy) {
            let migrated = with_lock(path, || {
                let mut public = read_document(path)?;
                let mut private = read_document(&private_path(path))?;
                separate(path, &mut public, &mut private, true)?;
                decode(public, private)
            });
            return match migrated {
                Ok(settings) => Ok(settings),
                Err(error) => {
                    let mut settings = decode(public, private.unwrap_or_default())?;
                    settings.warn_private(format!(
                        "Não foi possível migrar os dados privados. Os arquivos originais foram preservados. {error}"
                    ));
                    Ok(settings)
                }
            };
        }
        match private {
            Ok(private) => decode(public, private),
            Err(error) => {
                let mut settings = decode(public, Document::new())?;
                settings.warn_private(format!(
                    "Não foi possível abrir settings-private.json. O arquivo original foi preservado. {error}"
                ));
                Ok(settings)
            }
        }
    }

    pub(super) fn write(&self, path: &Path) -> io::Result<()> {
        with_lock(path, || {
            let mut public = read_document(path)?;
            let mut next_public = serde_json::to_value(PublicSettings {
                setup_completed: self.setup_completed,
                shortcuts: &self.shortcuts,
                dark: self.dark,
                auto_indent: self.auto_indent,
                auto_pairs: self.auto_pairs,
                fonts: self.fonts,
                profiles: &self.profiles,
                postgres_bin: &self.postgres_bin,
            })?
            .as_object_mut()
            .map(std::mem::take)
            .expect("PublicSettings serialize as an object");
            let private_file = private_path(path);
            let mut private = match read_document(&private_file) {
                Ok(private) => private,
                Err(error) => {
                    // A malformed sidecar must not be replaced by a normal profile edit.
                    let prior = decode(public.clone(), Document::new())?;
                    if self.operation_history_base.is_some()
                        || self.parameter_values != prior.parameter_values
                        || self.sql_libraries != prior.sql_libraries
                    {
                        return Err(error);
                    }
                    for key in PRIVATE_FIELDS.into_iter().chain([LEGACY_PARAMETERS]) {
                        if let Some(raw) = public.get(key) {
                            next_public.insert(key.into(), raw.clone());
                        }
                    }
                    return write_document(path, &next_public);
                }
            };
            // A legacy window may have written binds since we loaded this snapshot.
            // Preserve those until the next load can import and present them.
            separate(path, &mut public, &mut private, false)?;
            if let Some(legacy) = public.get(LEGACY_PARAMETERS) {
                next_public.insert(LEGACY_PARAMETERS.into(), legacy.clone());
            }
            if private_available() {
                let before = private.clone();
                update_private(
                    &mut private,
                    PARAMETERS,
                    &self.parameter_values,
                    self.parameter_values.is_empty(),
                )?;
                update_private(
                    &mut private,
                    LIBRARIES,
                    &self.sql_libraries,
                    self.sql_libraries.is_empty(),
                )?;
                if let Some(base) = &self.operation_history_base {
                    let raw = private.get(HISTORY).cloned().unwrap_or_default();
                    let decoded: serde_json::Result<OperationHistory> =
                        protected::decode_private(raw.clone());
                    let mut history = decoded.as_ref().cloned().unwrap_or_default();
                    history.merge(base, &self.operation_history);
                    match decoded {
                        Ok(current) if history == current => {}
                        Err(_) if history.is_empty() => {}
                        original => {
                            if original.is_err() {
                                stash_private(&mut private, HISTORY, raw);
                            }
                            write_section(&mut private, HISTORY, &history, history.is_empty())?;
                        }
                    }
                }
                if private != before {
                    write_document(&private_file, &private)?;
                }
            } else if !self.parameter_values.is_empty()
                || !self.sql_libraries.is_empty()
                || self.operation_history_base.is_some()
            {
                return Err(io::Error::other(
                    "Dados privados não salvos. Desbloqueie o cofre e reabra o DBear.",
                ));
            }
            if next_public != public {
                write_document(path, &next_public)?;
            }
            Ok(())
        })
    }

    fn warn_private(&mut self, warning: String) {
        self.private_warning = Some(match self.private_warning.take() {
            Some(previous) => format!("{previous} {warning}"),
            None => warning,
        });
    }
}

fn decode(mut public: Document, mut private: Document) -> io::Result<Settings> {
    let mut raw = |key| {
        let combined = public.remove(key);
        private.remove(key).or(combined).unwrap_or_default()
    };
    let parameters = protected::decode(raw(PARAMETERS));
    let libraries = protected::decode(raw(LIBRARIES));
    let history = protected::decode_private(raw(HISTORY));
    let legacy = protected::decode(public.remove(LEGACY_PARAMETERS).unwrap_or_default());
    let mut settings: Settings = serde_json::from_value(Value::Object(public))?;
    let mut unavailable = Vec::new();
    settings.parameter_values = usable(parameters, "parâmetros SQL", &mut unavailable);
    let used_keys: LegacyKeys =
        protected::decode(private.remove(LEGACY_KEYS).unwrap_or_default()).unwrap_or_default();
    for (scope, values) in usable::<ParameterValues>(legacy, "parâmetros antigos", &mut unavailable)
    {
        for (key, value) in values {
            if !used_keys
                .get(&scope)
                .is_some_and(|keys| keys.contains(&key))
            {
                settings
                    .parameter_values
                    .entry(scope.clone())
                    .or_default()
                    .entry(key)
                    .or_insert(value);
            }
        }
    }
    settings.sql_libraries = usable(libraries, "histórico SQL e favoritos", &mut unavailable);
    settings.operation_history = usable(history, "registro de operações", &mut unavailable);
    if !unavailable.is_empty() {
        settings.warn_private(format!(
            "Dados privados indisponíveis para esta conta e preservados nos arquivos · {}.",
            unavailable.join(", ")
        ));
    }
    if !private_available() {
        settings.warn_private(
            "Desbloqueie o cofre do sistema e reabra o DBear para recuperar os dados privados."
                .into(),
        );
    }
    Ok(settings)
}

fn separate(
    path: &Path,
    public: &mut Document,
    private: &mut Document,
    import_legacy: bool,
) -> io::Result<()> {
    let mut public_next = public.clone();
    let mut private_next = private.clone();
    #[cfg(unix)]
    if public.values().chain(private.values()).any(|value| {
        value
            .as_str()
            .is_some_and(|v| v.starts_with(protected::unix::PREFIX))
    }) {
        protected::unix::require_existing_key();
    }
    #[cfg(unix)]
    for doc in [&mut public_next, &mut private_next] {
        // Old combined files may contain these two maps as JSON. Protect
        // them before moving or stashing any values in the private file.
        for key in [PARAMETERS, LIBRARIES] {
            if let Some(value) = doc.get_mut(key)
                && value.is_object()
            {
                let old = std::mem::take(value);
                *value = if key == PARAMETERS {
                    protected::encode(&serde_json::from_value::<ParameterValues>(old)?)?
                } else {
                    protected::encode(&serde_json::from_value::<SqlLibraries>(old)?)?
                };
            }
        }
    }
    for key in [PARAMETERS, LIBRARIES, HISTORY] {
        if let Some(combined) = public_next.remove(key) {
            if let Some(stored) = private_next.get(key) {
                if *stored != combined && !combined.is_null() {
                    stash_private(&mut private_next, key, combined);
                }
            } else {
                private_next.insert(key.into(), combined);
            }
        }
    }
    if let Some(recovery) = public_next.remove(PRIVATE_RECOVERY) {
        match recovery {
            Value::Array(entries) => {
                for entry in entries {
                    keep_recovery(&mut private_next, entry);
                }
            }
            other => keep_recovery(&mut private_next, other),
        }
    }
    if import_legacy && let Some(legacy) = public_next.remove(LEGACY_PARAMETERS) {
        migrate_parameters(&mut private_next, legacy)?;
    }
    // Preserve the source until the full private document is durable. A failure
    // during removal can retry the migration without creating new operations.
    if *private != private_next {
        write_document(&private_path(path), &private_next)?;
        *private = private_next;
    }
    if *public != public_next {
        write_document(path, &public_next)?;
        *public = public_next;
    }
    Ok(())
}

fn usable<T: Default>(
    value: serde_json::Result<T>,
    name: &'static str,
    unavailable: &mut Vec<&'static str>,
) -> T {
    value.unwrap_or_else(|_| {
        unavailable.push(name);
        T::default()
    })
}

pub(super) fn private_path(path: &Path) -> PathBuf {
    path.with_file_name("settings-private.json")
}

pub(super) fn read_document(path: &Path) -> io::Result<Document> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Document::default()),
        Err(error) => Err(error),
    }
}

fn write_document(path: &Path, data: &Document) -> io::Result<()> {
    #[cfg(unix)]
    {
        // A legacy window may have written unprotected binds between load
        // and save. Avoid re-emitting them or replacing them with stale data.
        let opaque = |v: &Value| v.is_string() || v.is_null();
        if data.contains_key(LEGACY_PARAMETERS)
            || [PARAMETERS, LIBRARIES, HISTORY, LEGACY_KEYS]
                .iter()
                .any(|k| data.get(*k).is_some_and(|v| !opaque(v)))
            || data.get(PRIVATE_RECOVERY).is_some_and(|entries| {
                entries.as_array().is_none_or(|items| {
                    items
                        .iter()
                        .any(|item| !item.get("value").is_some_and(opaque))
                })
            })
        {
            return Err(io::Error::other(
                "Dados privados em formato antigo ou inválido. O arquivo original foi preservado. Reabra o DBear para importar os parâmetros.",
            ));
        }
    }
    write_atomic(path, &serde_json::to_vec_pretty(data)?)
}

fn with_lock<T>(path: &Path, update: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Caminho inválido"))?;
    fs::create_dir_all(dir)?;
    // Lock a stable sibling. Both settings files are replaced atomically.
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    update()
}

fn update_private<T: Serialize + DeserializeOwned + Default + PartialEq + protected::Section>(
    data: &mut Document,
    key: &str,
    next: &T,
    empty: bool,
) -> io::Result<()> {
    let raw = data.get(key).cloned().unwrap_or_default();
    match protected::decode::<T>(raw.clone()) {
        Ok(current) if current == *next => return Ok(()),
        Err(_) if empty => return Ok(()),
        Err(_) => stash_private(data, key, raw),
        Ok(_) => {}
    }
    write_section(data, key, next, empty)
}

fn write_section<T: Serialize + protected::Section>(
    data: &mut Document,
    key: &str,
    next: &T,
    empty: bool,
) -> io::Result<()> {
    if empty {
        data.remove(key);
    } else {
        data.insert(key.into(), protected::encode(next)?);
    }
    Ok(())
}

fn stash_private(data: &mut Document, key: &str, value: Value) {
    keep_recovery(data, serde_json::json!({ "field": key, "value": value }));
}

fn keep_recovery(data: &mut Document, entry: Value) {
    // Opaque values can be restored with the original account and vault.
    let recovered = data
        .entry(PRIVATE_RECOVERY.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !recovered.is_array() {
        *recovered = Value::Array(vec![std::mem::take(recovered)]);
    }
    let entries = recovered.as_array_mut().unwrap();
    if !entries.contains(&entry) {
        entries.push(entry);
    }
}

fn migrate_parameters(data: &mut Document, legacy: Value) -> io::Result<()> {
    let legacy: ParameterValues = protected::decode(legacy)?;
    let active_keys = data.get(LEGACY_KEYS).cloned().unwrap_or_default();
    let keys: serde_json::Result<LegacyKeys> = protected::decode(active_keys.clone());
    let unreadable_keys = keys.is_err();
    let mut keys = keys.unwrap_or_default();
    let active = data.get(PARAMETERS).cloned().unwrap_or_default();
    let parameters: serde_json::Result<ParameterValues> = protected::decode(active.clone());
    let mut current = parameters.as_ref().cloned().unwrap_or_default();
    let mut conflicts = ParameterValues::default();
    let mut found_new = false;
    for (scope, values) in legacy {
        let seen = keys.entry(scope.clone()).or_default();
        for (key, value) in values {
            // A stale old window may write a previously imported value even
            // after the user deliberately cleared it in the new version.
            if !seen.insert(key.clone()) {
                continue;
            }
            found_new = true;
            match current.entry(scope.clone()).or_default().entry(key.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(value);
                }
                Entry::Occupied(slot) if *slot.get() != value => {
                    conflicts
                        .entry(scope.clone())
                        .or_default()
                        .insert(key, value);
                }
                Entry::Occupied(_) => {}
            }
        }
    }
    if found_new {
        if unreadable_keys {
            stash_private(data, LEGACY_KEYS, active_keys);
        }
        data.insert(LEGACY_KEYS.into(), protected::encode(&keys)?);
    }
    if parameters
        .as_ref()
        .map_or(!current.is_empty(), |previous| *previous != current)
    {
        if parameters.is_err() {
            stash_private(data, PARAMETERS, active);
        }
        write_section(data, PARAMETERS, &current, false)?;
    }
    if !conflicts.is_empty() {
        stash_private(data, PARAMETERS, protected::encode(&conflicts)?);
    }
    Ok(())
}
