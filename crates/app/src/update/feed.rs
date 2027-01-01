use super::MAX_EXE;
use semver::Version;
use serde::Deserialize;
#[path = "version.rs"]
mod version;
pub(super) use version::stable_version;

pub(super) const ZIP_CHECKSUM: &str = "DBear-portable.zip.sha256";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Executable,
    LegacyZip,
}

impl Format {
    pub(super) fn filename(self) -> &'static str {
        match self {
            Self::Executable => "DBear.exe",
            Self::LegacyZip => "DBear-portable.zip",
        }
    }
}

#[derive(Debug)]
pub(super) struct Candidate {
    pub(super) version: Version,
    pub(super) format: Format,
    pub(super) url: String,
    pub(super) size: u64,
    pub(super) sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

impl Release {
    fn uploaded(&self, name: &str) -> Result<&Asset, String> {
        let mut matches = self.assets.iter().filter(|asset| asset.name == name);
        let Some(asset) = matches.next().filter(|a| a.state == "uploaded") else {
            return Err(format!("O arquivo {name} ainda não está disponível."));
        };
        if matches.next().is_some() {
            return Err(format!("O arquivo {name} está duplicado na publicação."));
        }
        Ok(asset)
    }
}

pub(super) fn select(json: &[u8], current: &Version) -> Result<Option<Candidate>, String> {
    let releases: Vec<Release> = serde_json::from_slice(json)
        .map_err(|_| "Resposta inválida ao consultar as versões do DBear.")?;
    let mut newer: Vec<_> = releases
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| Some((stable_version(&r.tag_name)?, r)))
        .filter(|(version, _)| version > current)
        .collect();
    newer.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let Some((version, release)) = newer.pop() else {
        return Ok(None);
    };
    if newer.last().is_some_and(|(v, _)| *v == version) {
        return Err(format!(
            "Há duas publicações do DBear para a versão {version}."
        ));
    }

    let format = if release
        .assets
        .iter()
        .any(|asset| asset.name == Format::Executable.filename())
    {
        Format::Executable
    } else {
        Format::LegacyZip
    };
    let filename = format.filename();
    let asset = release.uploaded(filename)?;
    let max_size = match format {
        Format::Executable => MAX_EXE,
        Format::LegacyZip => {
            release.uploaded(ZIP_CHECKSUM)?;
            128 * 1024 * 1024
        }
    };
    if !(1..=max_size).contains(&asset.size) {
        return Err("Tamanho inválido do arquivo de atualização do DBear.".into());
    }
    let digest = asset
        .digest
        .as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or("SHA-256 ausente ou inválido no arquivo de atualização do DBear.")?;

    // Only the validated tag is interpolated. Ignore URLs supplied in the release.
    let tag = &release.tag_name;
    Ok(Some(Candidate {
        version,
        format,
        url: format!("https://github.com/Atentor/DBear/releases/download/{tag}/{filename}"),
        size: asset.size,
        sha256: digest.to_ascii_lowercase(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn release(tag: &str) -> Value {
        json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": Format::LegacyZip.filename(), "state": "uploaded", "size": 123,
                 "digest": format!("sha256:{}", "Ab".repeat(32)),
                 "browser_download_url": "https://example.org/wrong.zip"},
                {"name": ZIP_CHECKSUM, "state": "uploaded", "size": 85}
            ]
        })
    }

    fn check(releases: Value) -> Result<Option<Candidate>, String> {
        select(
            &serde_json::to_vec(&releases).unwrap(),
            &Version::new(1, 2, 0),
        )
    }

    #[test]
    fn selects_highest_stable_version_from_the_project() {
        let mut draft = release("v3.0.0");
        draft["draft"] = json!(true);
        let mut preview = release("4.0.0");
        preview["prerelease"] = json!(true);
        let candidate = check(json!([
            draft,
            release("v1.10.0"),
            release("1.9.9"),
            preview,
            release("postgresql-tools-18.7-4"),
            release("v2.0.0-rc.1")
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(candidate.version, Version::new(1, 10, 0));
        assert_eq!(candidate.format, Format::LegacyZip);
        assert_eq!(candidate.size, 123);
        assert_eq!(candidate.sha256, "ab".repeat(32));
        assert_eq!(
            candidate.url,
            "https://github.com/Atentor/DBear/releases/download/v1.10.0/DBear-portable.zip"
        );
        assert_eq!(stable_version("65535.0.0"), Some(Version::new(65535, 0, 0)));
    }

    #[test]
    fn selects_a_standalone_executable() {
        let mut item = release("v2.0.0");
        item["assets"][0]["name"] = json!("DBear.exe");
        item["assets"][0]["size"] = json!(MAX_EXE);
        item["assets"].as_array_mut().unwrap().pop();
        let candidate = check(json!([release("v1.3.0"), item])).unwrap().unwrap();
        assert_eq!(candidate.format, Format::Executable);
        assert_eq!(candidate.size, MAX_EXE);
        assert_eq!(candidate.sha256, "ab".repeat(32));
        assert_eq!(
            candidate.url,
            "https://github.com/Atentor/DBear/releases/download/v2.0.0/DBear.exe"
        );
    }

    #[test]
    fn an_invalid_executable_does_not_fall_back_to_a_zip() {
        let mut item = release("v2.0.0");
        let exe = json!({"name": "DBear.exe", "state": "uploaded", "size": 456,
                         "digest": format!("sha256:{}", "cd".repeat(32))});
        item["assets"].as_array_mut().unwrap().push(exe.clone());
        assert_eq!(
            check(json!([item])).unwrap().unwrap().format,
            Format::Executable
        );
        for (field, value) in [
            ("state", json!("starter")),
            ("digest", json!(null)),
            ("size", json!(MAX_EXE + 1)),
        ] {
            let mut invalid = item.clone();
            invalid["assets"][2][field] = value;
            assert!(check(json!([invalid])).is_err());
        }
        item["assets"].as_array_mut().unwrap().push(exe);
        assert!(check(json!([item])).is_err());
    }

    #[test]
    fn ignores_old_and_non_release_tags() {
        for tag in [
            "1.2.0",
            "v1.1.9",
            "2.0.0+test",
            "v2.0",
            "V2.0.0",
            "v02.0.0",
            "2.0.0/path",
            "65536.0.0",
            "2.65536.0",
            "2.0.65536",
        ] {
            assert!(check(json!([release(tag)])).unwrap().is_none(), "{tag}");
        }
        assert!(check(json!([])).unwrap().is_none());
        assert!(check(json!({"message":"forbidden"})).is_err());
    }

    #[test]
    fn rejects_ambiguous_or_incomplete_updates_without_falling_back() {
        assert!(check(json!([release("v2.0.0"), release("2.0.0")])).is_err());
        let mut item = release("v2.0.0");
        for index in [0, 1] {
            let mut duplicate = item.clone();
            duplicate["assets"]
                .as_array_mut()
                .unwrap()
                .push(item["assets"][index].clone());
            assert!(check(json!([duplicate])).is_err());
            let mut pending = item.clone();
            pending["assets"][index]["state"] = json!("starter");
            assert!(check(json!([pending])).is_err());
        }
        item["assets"].as_array_mut().unwrap().pop();
        assert!(check(json!([item, release("v1.3.0")])).is_err());
    }

    #[test]
    fn rejects_invalid_digests_and_sizes() {
        for value in [
            json!(null),
            json!("sha256:00"),
            json!(format!("sha256:{}", "z".repeat(64))),
            json!(format!("sha512:{}", "a".repeat(64))),
        ] {
            let mut item = release("v2.0.0");
            item["assets"][0]["digest"] = value;
            assert!(check(json!([item])).is_err());
        }
        for size in [0, 128 * 1024 * 1024 + 1] {
            let mut item = release("v2.0.0");
            item["assets"][0]["size"] = json!(size);
            assert!(check(json!([item])).is_err());
        }
    }
}
