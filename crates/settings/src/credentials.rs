//! Saved profiles carry only an opaque reference. Passwords stay in the OS vault.
pub use native::{check, delete, load, save};

#[cfg(windows)]
mod native {
    use database::Profile;
    use keyring_core::{Entry, Error, api::CredentialStoreApi};
    use sha2::{Digest, Sha256};
    use std::{collections::HashMap, fmt::Write};
    use windows_native_keyring_store::Store;

    const MISSING: &str = "Senha salva não encontrada para esta conexão. Digite a senha novamente.";

    fn target(profile: &Profile, id: &str) -> Result<String, String> {
        // Bind the lookup to the exact destination and trust policy. A profile
        // rename is harmless, a change to the host or TLS settings is not.
        let destination = (
            id,
            &profile.host,
            profile.port,
            &profile.database,
            &profile.user,
            profile.tls,
            &profile.ca_file,
        );
        // Keep the exact v1/v2 bytes for existing credentials. Opting into 10G
        // must never make a password saved under a stricter policy available.
        let extended = profile.engine == database::Engine::Oracle
            && (profile.oracle_legacy || profile.oracle_sid);
        let (version, binding) = if !profile.oracle_wallet_dir.is_empty() {
            profile.check_oracle_wallet()?;
            (
                "v4",
                serde_json::to_vec(&(
                    destination,
                    profile.oracle_sid,
                    profile.oracle_allow_10g,
                    &profile.oracle_wallet_dir,
                )),
            )
        } else if profile.oracle_allow_10g {
            if !profile.can_allow_oracle_10g() {
                return Err("O verificador 10G exige o driver Oracle nativo e TCPS com verificação de certificado e host.".into());
            }
            ("v3", serde_json::to_vec(&(destination, profile.oracle_sid)))
        } else if extended {
            (
                "v2",
                serde_json::to_vec(&(
                    destination,
                    profile.oracle_sid,
                    profile.oracle_legacy,
                    profile.oracle_legacy.then_some(&profile.oracle_client_dir),
                )),
            )
        } else {
            ("v1", serde_json::to_vec(&destination))
        };
        let binding = binding.map_err(|_| "Não foi possível identificar a conexão.")?;
        let mut name = format!("RestGO DBAdmin/{}/{version}/", profile.engine);
        for byte in Sha256::digest(binding) {
            write!(name, "{byte:02x}").expect("writing to a string cannot fail");
        }
        Ok(name)
    }

    fn entry(profile: &Profile, id: &str) -> Result<Entry, String> {
        let name = target(profile, id)?;
        let options = HashMap::from([("target", name.as_str()), ("persistence", "local")]);
        Store::new()
            .and_then(|store| store.build("RestGO DBAdmin", &profile.user, Some(&options)))
            .map_err(|_| "Gerenciador de Credenciais do Windows indisponível.".into())
    }

    /// Create a new entry so the prior one can be kept until the profile is committed.
    pub fn save(profile: &Profile, password: &str) -> Result<String, String> {
        if password.is_empty() {
            return Err("Digite a senha antes de salvá-la.".into());
        }
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "Não foi possível gerar a referência da senha.")?;
        let id = format!("{:032x}", u128::from_be_bytes(bytes));
        entry(profile, &id)?
            .set_password(password)
            .map_err(|e| match e {
                Error::TooLong(..) => {
                    "A senha excede o limite do Gerenciador de Credenciais do Windows."
                }
                _ => "Não foi possível salvar a senha no Gerenciador de Credenciais do Windows.",
            })?;
        Ok(id)
    }

    fn read_error(error: Error) -> String {
        match error {
            Error::NoEntry => MISSING.into(),
            _ => "Não foi possível ler a senha salva no Windows. Digite a senha novamente.".into(),
        }
    }

    /// Check this profile's vault entry without requesting its password.
    pub fn check(profile: &Profile) -> Result<(), String> {
        let id = profile.credential_id.as_deref().ok_or(MISSING)?;
        entry(profile, id)?
            .get_attributes()
            .map(|_| ())
            .map_err(read_error)
    }

    pub fn load(profile: &Profile) -> Result<String, String> {
        let id = profile.credential_id.as_deref().ok_or(MISSING)?;
        entry(profile, id)?.get_password().map_err(read_error)
    }

    pub fn delete(profile: &Profile) -> Result<(), String> {
        let Some(id) = profile.credential_id.as_deref() else {
            return Ok(());
        };
        match entry(profile, id)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(_) => Err(
                "Não foi possível remover a senha do Gerenciador de Credenciais do Windows.".into(),
            ),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use database::TlsMode;

        fn sample() -> Profile {
            Profile {
                name: "Perfil de teste".into(),
                host: "db.example.invalid".into(),
                database: "Loja".into(),
                user: "teste".into(),
                ca_file: "root.pem".into(),
                ..Profile::default()
            }
        }

        #[test]
        fn oracle_wallet_binds_profile_to_explicit_tcps_and_policy() {
            let mut p = Profile {
                engine: database::Engine::Oracle,
                ca_file: String::new(),
                oracle_wallet_dir: r"C:\Wallet".into(),
                ..sample()
            };
            let key = target(&p, "reference").unwrap();
            assert!(key.contains("/v4/"));
            p.oracle_allow_10g = true;
            assert_ne!(key, target(&p, "reference").unwrap());
            p.oracle_allow_10g = false;
            p.oracle_wallet_dir.push('2');
            assert_ne!(key, target(&p, "reference").unwrap());
            p.oracle_legacy = true;
            assert!(target(&p, "reference").is_err());
        }

        #[test]
        fn oracle_login_bindings_distinguish_service_sid_and_instant_client() {
            let mut p = Profile {
                engine: database::Engine::Oracle,
                ..sample()
            };
            let mut targets = std::collections::HashSet::new();
            for legacy in [false, true] {
                for sid in [false, true] {
                    p.oracle_sid = sid;
                    p.oracle_legacy = legacy;
                    p.oracle_client_dir.clear();
                    let key = target(&p, "reference").unwrap();
                    assert!(key.contains(if legacy || sid { "/v2/" } else { "/v1/" }));
                    assert!(targets.insert(key.clone()));
                    p.oracle_client_dir = r"C:\Oracle\Instant Client".into();
                    let other = target(&p, "reference").unwrap();
                    if legacy {
                        assert!(targets.insert(other));
                    } else {
                        assert_eq!(other, key);
                        p.oracle_allow_10g = true;
                        let opt_in = target(&p, "reference").unwrap();
                        assert!(opt_in.contains("/v3/"));
                        assert!(targets.insert(opt_in));
                        p.oracle_allow_10g = false;
                        assert_eq!(target(&p, "reference").unwrap(), key);
                    }
                }
            }
        }

        #[test]
        fn oracle_10g_credentials_require_native_verified_tcps() {
            let mut p = Profile {
                engine: database::Engine::Oracle,
                oracle_allow_10g: true,
                ..sample()
            };
            for mode in [TlsMode::Require, TlsMode::Disable] {
                p.tls = mode;
                assert!(target(&p, "ref").is_err());
            }
            p.tls = TlsMode::VerifyFull;
            p.oracle_legacy = true;
            assert!(target(&p, "ref").is_err());
        }

        #[test]
        fn only_an_alias_change_preserves_the_target() {
            let p = sample();
            let original = target(&p, "a").unwrap();
            assert_ne!(original, target(&p, "b").unwrap());
            let other = Profile {
                engine: database::Engine::Oracle,
                ..p.clone()
            };
            assert_ne!(target(&p, "id"), target(&other, "id"));
            let renamed = Profile {
                name: "Novo".into(),
                ..p.clone()
            };
            assert_eq!(original, target(&renamed, "a").unwrap());
            for changed in [
                Profile {
                    host: "elsewhere.invalid".into(),
                    ..p.clone()
                },
                Profile {
                    port: 5433,
                    ..p.clone()
                },
                Profile {
                    database: "loja".into(),
                    ..p.clone()
                },
                Profile {
                    user: "Teste".into(),
                    ..p.clone()
                },
                Profile {
                    tls: TlsMode::Require,
                    ..p.clone()
                },
                Profile {
                    tls: TlsMode::Disable,
                    ..p.clone()
                },
                Profile {
                    ca_file: "other.pem".into(),
                    ..p.clone()
                },
            ] {
                assert_ne!(original, target(&changed, "a").unwrap());
            }
        }

        #[test]
        #[ignore = "Creates and removes temporary credentials in Windows Credential Manager"]
        fn windows_vault_round_trip() {
            struct Temporary(Profile);
            impl Drop for Temporary {
                fn drop(&mut self) {
                    let _ = delete(&self.0);
                }
            }
            let mut profile = Temporary(sample());
            let secret = "  exemplo-Água-🌿  ";
            profile.0.credential_id = Some(save(&profile.0, secret).unwrap());
            let json = serde_json::to_string(&profile.0).unwrap();
            assert!(!json.contains(secret));
            let mut reopened: Profile = serde_json::from_str(&json).unwrap();
            reopened.name = "Outro nome".into();
            check(&reopened).unwrap();
            assert_eq!(load(&reopened).unwrap(), secret);
            let attrs = entry(&reopened, reopened.credential_id.as_deref().unwrap())
                .unwrap()
                .get_attributes()
                .unwrap();
            assert_eq!(attrs["persistence"], "Local");
            let mut other = reopened.clone();
            for mode in [TlsMode::Require, TlsMode::Disable] {
                other.tls = mode;
                assert_eq!(check(&other).unwrap_err(), MISSING);
                assert_eq!(load(&other).unwrap_err(), MISSING);
            }
            let mut replacement = Temporary(reopened.clone());
            replacement.0.credential_id = Some(save(&reopened, "outra-senha").unwrap());
            assert_ne!(reopened.credential_id, replacement.0.credential_id);
            assert_eq!(load(&reopened).unwrap(), secret);
            delete(&reopened).unwrap();
            delete(&reopened).unwrap();
            assert_eq!(check(&reopened).unwrap_err(), MISSING);
            assert_eq!(load(&reopened).unwrap_err(), MISSING);
            assert_eq!(load(&replacement.0).unwrap(), "outra-senha");
            delete(&replacement.0).unwrap();
            assert_eq!(load(&replacement.0).unwrap_err(), MISSING);

            let mut oci = Temporary(Profile {
                engine: database::Engine::Oracle,
                oracle_sid: true,
                oracle_legacy: true,
                oracle_client_dir: r"C:\Oracle\instantclient_11_2".into(),
                tls: TlsMode::Disable,
                ca_file: String::new(),
                ..sample()
            });
            oci.0.credential_id = Some(save(&oci.0, secret).unwrap());
            assert_eq!(load(&oci.0).unwrap(), secret);
            for changed in [
                Profile {
                    oracle_sid: false,
                    ..oci.0.clone()
                },
                Profile {
                    oracle_legacy: false,
                    ..oci.0.clone()
                },
                Profile {
                    oracle_client_dir: String::new(),
                    ..oci.0.clone()
                },
            ] {
                assert_eq!(load(&changed).unwrap_err(), MISSING);
            }
            delete(&oci.0).unwrap();
            assert_eq!(check(&oci.0).unwrap_err(), MISSING);
        }
    }
}

#[cfg(not(windows))]
mod native {
    use database::Profile;
    const UNAVAILABLE: &str = "O armazenamento de senhas está disponível apenas no Windows.";

    pub fn save(_: &Profile, _: &str) -> Result<String, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn load(_: &Profile) -> Result<String, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn check(_: &Profile) -> Result<(), String> {
        Err(UNAVAILABLE.into())
    }

    pub fn delete(profile: &Profile) -> Result<(), String> {
        if profile.credential_id.is_none() {
            Ok(())
        } else {
            Err(UNAVAILABLE.into())
        }
    }
}
