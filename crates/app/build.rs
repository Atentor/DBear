use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
    imageops::{FilterType, resize},
};
use std::{env, error::Error, fs, path::PathBuf};
use winresource::{VersionInfo, WindowsResource};

fn main() -> Result<(), Box<dyn Error>> {
    // A workstation-only instruction set can silently break portable releases.
    // Runtime-dispatched crypto/graphics implementations remain available.
    if env::var("TARGET")? == "x86_64-pc-windows-msvc" && env::var("PROFILE")? == "release" {
        let flags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
        let features = env::var("CARGO_CFG_TARGET_FEATURE")?;
        if flags.contains("target-cpu=native")
            || features
                .split(',')
                .any(|f| f.starts_with("avx") || matches!(f, "fma" | "bmi1" | "bmi2" | "sha"))
        {
            return Err("DBear portátil requer x86-64 genérico. Remova target-cpu=native e extensões de CPU obrigatórias.".into());
        }
    }
    const LOGO: &str = "../../assets/Logo.png";
    println!("cargo:rerun-if-changed={LOGO}");
    println!("cargo:rerun-if-env-changed=DBEAR_RELEASE_TAG");
    let release = env::var("DBEAR_RELEASE_TAG")
        .ok()
        .map(|tag| semver::Version::parse(tag.strip_prefix('v').unwrap_or(&tag)))
        .transpose()?;
    if let Some(version) = &release {
        println!("cargo:rustc-env=DBEAR_RELEASE_VERSION={version}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let logo = image::open(LOGO)?.into_rgba8();
    assert_eq!(logo.width(), logo.height(), "Logo.png deve ser quadrada");

    let windows = env::var("CARGO_CFG_TARGET_OS")? == "windows";
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let display = matches!(size, 64 | 256);
        if !windows && !display {
            continue;
        }
        let pixels = resize(&logo, size, size, FilterType::Lanczos3).into_raw();
        if display {
            fs::write(out.join(format!("logo-{size}.rgba")), &pixels)?;
        }
        if windows {
            frames.push(IcoFrame::as_png(
                &pixels,
                size,
                size,
                ExtendedColorType::Rgba8,
            )?);
        }
    }
    if windows {
        let icon = out.join("DBear.ico");
        IcoEncoder::new(fs::File::create(&icon)?).encode_images(&frames)?;
        let mut resource = WindowsResource::new();
        if let Some(version) = release {
            // Windows stores each of the four version components in 16 bits.
            for component in [version.major, version.minor, version.patch] {
                u16::try_from(component)?;
            }
            let packed = (version.major << 48) | (version.minor << 32) | (version.patch << 16);
            let text = version.to_string();
            resource
                .set("FileVersion", &text)
                .set("ProductVersion", &text)
                .set_version_info(VersionInfo::FILEVERSION, packed)
                .set_version_info(VersionInfo::PRODUCTVERSION, packed);
        }
        resource
            .set_icon(&icon.to_string_lossy())
            .set("ProductName", "DBear")
            .set("FileDescription", "DBear")
            .set("OriginalFilename", "DBear.exe")
            .compile_for("DBear")?;
    }
    Ok(())
}
