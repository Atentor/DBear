//! Persist private editor data only with the current Windows user's protection.
//! On other platforms the application keeps such data in memory only.
#[cfg(windows)]
use super::workspace::{Operation, dpapi};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};

pub(super) fn serialize<S: Serializer, T: Serialize>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[cfg(windows)]
    {
        use serde::ser::Error;
        use std::fmt::Write as _;
        let data = zeroize::Zeroizing::new(serde_json::to_vec(value).map_err(Error::custom)?);
        let bytes = dpapi(&data, Operation::Protect).map_err(Error::custom)?;
        let mut protected = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            write!(protected, "{b:02x}").unwrap();
        }
        serializer.serialize_str(&protected)
    }
    #[cfg(not(windows))]
    {
        let _ = value;
        serializer.serialize_none()
    }
}

pub(super) fn deserialize<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    use serde::de::Error;
    decode(serde_json::Value::deserialize(deserializer)?).map_err(Error::custom)
}

pub(super) fn decode<T: DeserializeOwned + Default>(
    value: serde_json::Value,
) -> serde_json::Result<T> {
    use serde::de::Error;
    if value.is_null() {
        return Ok(T::default());
    }
    let Some(blob) = value.as_str() else {
        return serde_json::from_value(value).map_err(Error::custom);
    };
    #[cfg(windows)]
    {
        if !blob.is_ascii() || !blob.len().is_multiple_of(2) {
            return Err(Error::custom("Dados privados do editor inválidos."));
        }
        let bytes = (0..blob.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&blob[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(Error::custom)?;
        let data = zeroize::Zeroizing::new(dpapi(&bytes, Operation::Unprotect).map_err(|_| {
            Error::custom("Dados privados do editor indisponíveis para este usuário do Windows.")
        })?);
        serde_json::from_slice(&data).map_err(Error::custom)
    }
    #[cfg(not(windows))]
    {
        let _ = blob;
        Err(Error::custom(
            "Os dados privados do editor requerem o perfil original do Windows.",
        ))
    }
}

/// New private settings have no cleartext legacy format to import.
pub(super) fn deserialize_private<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    use serde::de::Error;
    decode_private(serde_json::Value::deserialize(deserializer)?).map_err(Error::custom)
}

pub(super) fn decode_private<T: DeserializeOwned + Default>(
    value: serde_json::Value,
) -> serde_json::Result<T> {
    use serde::de::Error;
    if !value.is_string() && !value.is_null() {
        return Err(Error::custom(
            "O registro operacional deve estar protegido pelo usuário do Windows.",
        ));
    }
    decode(value)
}

pub(super) fn encode<T: Serialize>(value: &T) -> serde_json::Result<serde_json::Value> {
    serialize(value, serde_json::value::Serializer)
}
