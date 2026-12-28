// DBear extension to rust-oracledb 26.0.0-beta.7. UPL-1.0 OR Apache-2.0.
// Only for a 10G challenge on an explicitly enabled, verified TCPS session.
use super::{AuthMessage, AuthType, Error, constants, get_derived_key};
use aes::cipher::{
    BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::NoPadding,
};
use rand::RngExt;
use zeroize::Zeroizing;

const IV: [u8; 16] = [0; 16];
type Key = Zeroizing<[u8; 16]>;

// Oracle's legacy verifier is case-insensitive. Only the derivation uses
// uppercase UTF-16BE. The password in AUTH_PASSWORD retains its original bytes.
fn password_key(user: &str, password: &str) -> Result<Key, Error> {
    const INITIAL: [u8; 8] = 0x0123_4567_89ab_cdefu64.to_be_bytes();
    let chars =
        user.chars().chain(password.chars()).flat_map(char::to_uppercase);
    let units: usize = chars.clone().map(char::len_utf16).sum();
    let size = (2 * units).next_multiple_of(8);
    let mut text = Zeroizing::new(Vec::with_capacity(size));
    for c in chars {
        for unit in c.encode_utf16(&mut [0; 2]) {
            text.extend(unit.to_be_bytes());
        }
    }
    if size == 0 {
        return Err(Error::invalid_auth_challenge());
    }
    text.resize(size, 0);
    let mut blocks = Zeroizing::new(vec![0u8; size]);
    let mut key = Zeroizing::new(INITIAL);
    for _ in 0..2 {
        cbc::Encryptor::<des::Des>::new((&*key).into(), (&[0u8; 8]).into())
            .encrypt_padded_b2b::<NoPadding>(&text, &mut blocks)
            .map_err(|_| Error::invalid_auth_challenge())?;
        key.copy_from_slice(&blocks[size - 8..]);
    }
    let mut output = Key::default();
    output[..8].copy_from_slice(&*key);
    Ok(output)
}

fn combine(
    client: &[u8; 32],
    server: &[u8; 32],
    salt: &[u8; 16],
    rounds: u32,
) -> Key {
    let mut input = Zeroizing::new([0u8; 32]);
    input[..16].copy_from_slice(&client[..16]);
    input[16..].copy_from_slice(&server[..16]);
    let encoded = Zeroizing::new(base16ct::upper::encode_string(&*input));
    let mut key = Key::default();
    get_derived_key(encoded.as_bytes(), salt, rounds, &mut *key);
    key
}

impl AuthMessage {
    fn challenge_field<const N: usize>(
        &self,
        name: &str,
    ) -> Result<[u8; N], Error> {
        let value = self
            .session_data
            .get(name)
            .filter(|value| value.len() == 2 * N)
            .ok_or_else(Error::invalid_auth_challenge)?;
        let mut bytes = [0; N];
        base16ct::mixed::decode(value, &mut bytes)
            .map_err(|_| Error::invalid_auth_challenge())?;
        Ok(bytes)
    }

    pub(super) fn generate_10g_verifier(
        &mut self,
        auth_type: &AuthType,
    ) -> Result<(), Error> {
        let AuthType::Password { user, new_password: None, .. } = auth_type
        else {
            return Err(Error::invalid_auth_challenge());
        };
        // Only the 32-byte O5LOGON challenge with explicit session key
        // derivation is supported. Never guess parameters or retry with MD5.
        let mut server =
            Zeroizing::new(self.challenge_field::<32>("AUTH_SESSKEY")?);
        let salt = self.challenge_field::<16>("AUTH_PBKDF2_CSK_SALT")?;
        let rounds = self
            .session_data
            .get("AUTH_PBKDF2_SDER_COUNT")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| (3..=1_000_000).contains(n))
            .ok_or_else(Error::invalid_auth_challenge)?;
        let password = Zeroizing::new(auth_type.get_password_bytes());
        let key = password_key(user, std::str::from_utf8(&password)?)?;
        cbc::Decryptor::<aes::Aes128>::new((&*key).into(), (&IV).into())
            .decrypt_padded::<NoPadding>(&mut *server)
            .map_err(|_| Error::invalid_auth_challenge())?;
        let mut client = Zeroizing::new([0u8; 32]);
        rand::rng().fill(&mut *client);
        let combo = combine(&client, &server, &salt, rounds);
        let mut encrypted = [0u8; 32];
        cbc::Encryptor::<aes::Aes128>::new((&*key).into(), (&IV).into())
            .encrypt_padded_b2b::<NoPadding>(&*client, &mut encrypted)
            .map_err(|_| Error::invalid_auth_challenge())?;
        self.add_pair_binary("AUTH_SESSKEY", &encrypted, 1);
        self.encrypt_password("AUTH_PASSWORD", &password, &*combo);
        self.combo_key = Some(Zeroizing::new(combo.to_vec()));
        // Only the second reply may supply server proof and session metadata.
        self.session_data.clear();
        Ok(())
    }

    pub(crate) fn verify_10g_response(&self) -> Result<(), Error> {
        if self.verifier_type != constants::VERIFIER_TYPE_10G {
            return Ok(());
        }
        let key =
            self.combo_key.as_ref().ok_or_else(Error::invalid_server_proof)?;
        let value = self
            .session_data
            .get("AUTH_SVR_RESPONSE")
            .filter(|s| (64..=128).contains(&s.len()) && s.len() % 32 == 0)
            .ok_or_else(Error::invalid_server_proof)?;
        let mut proof = Zeroizing::new(
            base16ct::mixed::decode_vec(value)
                .map_err(|_| Error::invalid_server_proof())?,
        );
        cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &IV)
            .map_err(|_| Error::invalid_server_proof())?
            .decrypt_padded::<NoPadding>(&mut proof)
            .map_err(|_| Error::invalid_server_proof())?;
        if &proof[16..32] != b"SERVER_TO_CLIENT" {
            return Err(Error::invalid_server_proof());
        }
        for name in ["AUTH_SESSION_ID", "AUTH_SERIAL_NUM", "AUTH_VERSION_NO"] {
            self.session_data
                .get(name)
                .and_then(|v| v.parse::<usize>().ok())
                .ok_or_else(Error::invalid_server_proof)?;
        }
        for name in [
            "AUTH_INSTANCE_NO",
            "AUTH_MAX_IDEN_LENGTH",
            "AUTH_MAX_OPEN_CURSORS",
        ] {
            if self
                .session_data
                .get(name)
                .is_some_and(|v| v.parse::<usize>().is_err())
            {
                return Err(Error::invalid_server_proof());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_key_vectors() {
        // Synthetic inputs cross-checked with OpenSSL. The last case
        // has no partial DES block and must not acquire another block.
        for (user, password, expected) in [
            ("DBear", "Pass123", "f19382fd8c8629af"),
            ("Tést", "áβ🧩", "e4ab8d4bbf6373ab"),
            ("TEST", "1234", "dfb353c5784af640"),
        ] {
            let key = password_key(user, password).unwrap();
            assert_eq!(base16ct::lower::encode_string(&key[..8]), expected);
            assert_eq!(&key[8..], &[0; 8]);
        }
        let key = combine(&[1; 32], &[2; 32], &[3; 16], 4096);
        assert_eq!(
            base16ct::lower::encode_string(&*key),
            "8a0f5eaf7259544d828fe761671460d3"
        );
    }

    fn challenge() -> AuthMessage {
        let mut message = AuthMessage::new();
        message.verifier_type = constants::VERIFIER_TYPE_10G;
        message.session_data = [
            ("AUTH_SESSKEY".into(), "12".repeat(32)),
            ("AUTH_PBKDF2_CSK_SALT".into(), "34".repeat(16)),
            ("AUTH_PBKDF2_SDER_COUNT".into(), "3".into()),
        ]
        .into();
        message
    }

    #[test]
    fn invalid_fields_never_produce_password_pairs() {
        let credentials = AuthType::password("DBear", "Test");
        for (field, value) in [
            ("AUTH_SESSKEY", "00".repeat(48)),
            ("AUTH_SESSKEY", "ZZ".repeat(32)),
            ("AUTH_PBKDF2_CSK_SALT", "00".repeat(15)),
            ("AUTH_PBKDF2_SDER_COUNT", "0".into()),
            ("AUTH_PBKDF2_SDER_COUNT", "1000001".into()),
            ("AUTH_PBKDF2_SDER_COUNT", "NaN".into()),
        ] {
            let mut message = challenge();
            message.session_data.insert(field.into(), value);
            assert!(message.generate_10g_verifier(&credentials).is_err());
            assert!(message.pairs.is_empty() && message.combo_key.is_none());
            message.session_data.remove(field);
            assert!(message.generate_10g_verifier(&credentials).is_err());
        }
    }

    #[test]
    fn no_session_without_a_valid_second_phase_proof() {
        let mut message = challenge();
        message
            .session_data
            .insert("AUTH_SVR_RESPONSE".into(), "AA".repeat(32));
        message
            .generate_10g_verifier(&AuthType::password("DBear", "Test"))
            .unwrap();
        assert!(message.session_data.is_empty());
        assert_eq!(message.pairs.len(), 2);
        assert_eq!(message.pairs[0].key, "AUTH_SESSKEY");
        assert_eq!(message.pairs[0].value.len(), 64);
        assert_eq!(message.pairs[1].key, "AUTH_PASSWORD");
        assert_eq!(message.pairs[1].value.len(), 64);
        // Isolate proof rejection from rejection for missing numeric fields.
        for name in ["AUTH_SESSION_ID", "AUTH_SERIAL_NUM", "AUTH_VERSION_NO"] {
            message.session_data.insert(name.into(), "1".into());
        }
        assert!(message.verify_10g_response().is_err());
        for value in ["GG".repeat(32), "00".repeat(16), "00".repeat(32)] {
            message.session_data.insert("AUTH_SVR_RESPONSE".into(), value);
            assert!(message.verify_10g_response().is_err());
        }
    }
}
