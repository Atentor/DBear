//! The release signing key is pinned at compile time. Each executable carries
//! its own signature so a backup can be authenticated offline as well.
use super::download::MAX_EXE;
use ring::signature;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

const MAGIC: &[u8; 8] = b"DBEARS01";
const TRAILER: usize = MAGIC.len() + 64;
const CONTEXT: &[u8] = b"DBear Windows x64 update v1\0";

fn parse_key(value: Option<&str>) -> Option<[u8; 32]> {
    let value = value?;
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16).ok()?;
    }
    (key != [0; 32]).then_some(key)
}

pub(super) fn public_key() -> Option<[u8; 32]> {
    parse_key(option_env!("DBEAR_UPDATE_PUBLIC_KEY"))
}

/// Refuse writes and renames during verification, until ReplaceFileW needs
/// exclusive access. Only the path backed by this handle can be installed.
pub(super) struct Verified {
    _lock: File,
    path: PathBuf,
}

impl Verified {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn release(self) -> PathBuf {
        self.path
    }
}

pub(super) fn verify(path: &Path) -> Result<Verified, String> {
    let key = public_key().ok_or("Chave de atualização do DBear ausente ou inválida.")?;
    check(path, &key)
}

fn check(path: &Path, key: &[u8; 32]) -> Result<Verified, String> {
    let mut file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("Não foi possível reservar o executável. {e}"))?;
    let read_error = |e| format!("Não foi possível ler o executável do DBear. {e}");
    let info = file.metadata().map_err(read_error)?;
    if !info.is_file()
        || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.len() > MAX_EXE
    {
        return Err("Executável de atualização inválido.".into());
    }
    let missing = "O executável não contém a assinatura de atualização do DBear.";
    if info.len() <= TRAILER as u64 {
        return Err(missing.into());
    }

    // Hash exactly the bytes preceding the marker and signature. Keep memory
    // bounded and use the same locked handle for the metadata and all reads.
    let mut remaining = info.len() - TRAILER as u64;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    while remaining > 0 {
        let n = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..n]).map_err(read_error)?;
        digest.update(&buffer[..n]);
        remaining -= n as u64;
    }
    let mut trailer = [0; TRAILER];
    file.read_exact(&mut trailer).map_err(read_error)?;
    let signature = trailer.strip_prefix(MAGIC).ok_or(missing)?;
    let mut message = [0; CONTEXT.len() + 32];
    message[..CONTEXT.len()].copy_from_slice(CONTEXT);
    message[CONTEXT.len()..].copy_from_slice(&digest.finalize());
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(&message, signature)
        .map_err(|_| "A assinatura de atualização do DBear é inválida.")?;
    Ok(Verified {
        _lock: file,
        path: path.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::fs;

    #[test]
    fn requires_one_lowercase_hex_public_key() {
        let key = "ab".repeat(32);
        assert_eq!(parse_key(Some(&key)), Some([0xab; 32]));
        for invalid in [
            None,
            Some(""),
            Some(&key[..63]),
            Some(&format!("{key}\n")),
            Some(&format!("{key},{key}")),
            Some(&key.to_uppercase()),
            Some(&"z".repeat(64)),
            Some(&"é".repeat(32)),
            Some(&"0".repeat(64)),
        ] {
            assert!(parse_key(invalid).is_none());
        }
    }

    fn signed(payload: &[u8], context: &[u8], pair: &Ed25519KeyPair) -> Vec<u8> {
        let mut message = context.to_vec();
        message.extend_from_slice(&Sha256::digest(payload));
        let mut result = payload.to_vec();
        result.extend_from_slice(b"DBEARS01");
        result.extend_from_slice(pair.sign(&message).as_ref());
        result
    }

    #[test]
    fn verifies_the_entire_image_and_keeps_the_file_locked() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("DBear.exe");
        let pair = Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
        let key = pair.public_key().as_ref().try_into().unwrap();
        let other = Ed25519KeyPair::from_seed_unchecked(&[2; 32]).unwrap();
        let payload = vec![0x55; 2 * 64 * 1024 + 11];
        let mut bytes = signed(&payload, b"DBear Windows x64 update v1\0", &pair);
        fs::write(&exe, &bytes).unwrap();
        let verified = check(&exe, key).unwrap();
        assert_eq!(verified.path(), exe);
        assert!(File::options().write(true).open(&exe).is_err());
        assert!(fs::rename(&exe, dir.path().join("new.exe")).is_err());
        assert_eq!(verified.release(), exe);
        assert!(check(&exe, other.public_key().as_ref().try_into().unwrap()).is_err());

        for i in [0, 65_536, payload.len() - 1, payload.len(), bytes.len() - 1] {
            bytes[i] ^= 1;
            fs::write(&exe, &bytes).unwrap();
            assert!(check(&exe, key).is_err());
            bytes[i] ^= 1;
        }
        for invalid in [&bytes[..bytes.len() - 1], &payload[..], b"unsigned"] {
            fs::write(&exe, invalid).unwrap();
            assert!(check(&exe, key).is_err());
        }
        bytes.push(0);
        fs::write(&exe, &bytes).unwrap();
        assert!(check(&exe, key).is_err());
        fs::write(
            &exe,
            signed(&payload, b"DBear Windows x64 update v1", &pair),
        )
        .unwrap();
        assert!(check(&exe, key).is_err());
    }
}
