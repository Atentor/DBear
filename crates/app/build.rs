use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
    imageops::{FilterType, resize},
};
use std::{env, error::Error, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    const LOGO: &str = "../../assets/Logo.png";
    println!("cargo:rerun-if-changed={LOGO}");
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
        winresource::WindowsResource::new()
            .set_icon(&icon.to_string_lossy())
            .set("ProductName", "DBear")
            .set("FileDescription", "DBear")
            .set("OriginalFilename", "DBear.exe")
            .compile_for("DBear")?;
    }
    Ok(())
}
