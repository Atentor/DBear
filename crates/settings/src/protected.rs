//! Private settings are protected by DPAPI or a key stored in the user's vault.
#[cfg(windows)]
use super::workspace::{Operation, dpapi};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
#[cfg(unix)]
pub(super) mod unix;

// Keep the associated data stable across Rust type renames. A ciphertext
// copied to a different field must not be accepted, even for an empty map.
pub(super) trait Section {
    #[cfg(unix)]
    const FIELD: &'static str;
}
macro_rules! section {
    ($type:ty, $field:ident) => {
        impl Section for $type {
            #[cfg(unix)]
            const FIELD: &'static str = super::storage::$field;
        }
    };
}
section!(super::ParameterValues, PARAMETERS);
section!(super::SqlLibraries, LIBRARIES);
section!(super::OperationHistory, HISTORY);
section!(super::storage::LegacyKeys, LEGACY_KEYS);

pub(super) fn serialize<S: Serializer, T: Serialize + Section>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    use serde::ser::Error;
    use std::fmt::Write as _;
    let data = zeroize::Zeroizing::new(serde_json::to_vec(value).map_err(Error::custom)?);
    #[cfg(windows)]
    let bytes = dpapi(&data, Operation::Protect).map_err(Error::custom)?;
    #[cfg(unix)]
    let bytes = unix::seal(T::FIELD, data).map_err(Error::custom)?;
    let mut protected = String::with_capacity(bytes.len() * 2);
    #[cfg(unix)]
    protected.push_str(unix::PREFIX);
    for b in bytes {
        write!(protected, "{b:02x}").unwrap();
    }
    serializer.serialize_str(&protected)
}

pub(super) fn deserialize<'de, D: Deserializer<'de>, T: DeserializeOwned + Default + Section>(
    deserializer: D,
) -> Result<T, D::Error> {
    use serde::de::Error;
    decode(serde_json::Value::deserialize(deserializer)?).map_err(Error::custom)
}

pub(super) fn decode<T: DeserializeOwned + Default + Section>(
    value: serde_json::Value,
) -> serde_json::Result<T> {
    use serde::de::Error;
    if value.is_null() {
        return Ok(T::default());
    }
    let Some(blob) = value.as_str() else {
        return serde_json::from_value(value).map_err(Error::custom);
    };
    #[cfg(unix)]
    let blob = blob
        .strip_prefix(unix::PREFIX)
        .ok_or_else(|| Error::custom("Dados privados de outro formato ou sistema."))?;
    if !blob.is_ascii() || !blob.len().is_multiple_of(2) {
        return Err(Error::custom("Dados privados do editor inválidos."));
    }
    let bytes = (0..blob.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&blob[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(Error::custom)?;
    #[cfg(windows)]
    let data = zeroize::Zeroizing::new(dpapi(&bytes, Operation::Unprotect).map_err(|_| {
        Error::custom("Dados privados do editor indisponíveis para este usuário do Windows.")
    })?);
    #[cfg(unix)]
    let data = unix::open(T::FIELD, bytes).map_err(Error::custom)?;
    serde_json::from_slice(&data).map_err(Error::custom)
}

/// New private settings have no cleartext legacy format to import.
pub(super) fn deserialize_private<
    'de,
    D: Deserializer<'de>,
    T: DeserializeOwned + Default + Section,
>(
    deserializer: D,
) -> Result<T, D::Error> {
    use serde::de::Error;
    decode_private(serde_json::Value::deserialize(deserializer)?).map_err(Error::custom)
}

pub(super) fn decode_private<T: DeserializeOwned + Default + Section>(
    value: serde_json::Value,
) -> serde_json::Result<T> {
    use serde::de::Error;
    if !value.is_string() && !value.is_null() {
        return Err(Error::custom(
            "O registro operacional deve estar protegido pela conta do sistema.",
        ));
    }
    decode(value)
}

pub(super) fn encode<T: Serialize + Section>(value: &T) -> serde_json::Result<serde_json::Value> {
    serialize(value, serde_json::value::Serializer)
}
