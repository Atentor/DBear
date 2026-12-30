use super::fonts::{EDITOR_FONT, PROPORTIONAL_FONT, SCRIPT_FONT, SEMIBOLD_FONT, named};
use egui::{Context, FontData, FontDefinitions, FontFamily, Id};
use settings::FontWeight;
use std::sync::Arc;

const EDITOR_WEIGHT_PREFIX: &str = "DBear editor weight ";

pub(super) fn editor_family(weighted: &FontFamily) -> FontFamily {
    let FontFamily::Name(name) = weighted else {
        return weighted.clone();
    };
    FontFamily::Name(format!("{EDITOR_WEIGHT_PREFIX}{name}").into())
}

/// Identify an explicitly weighted editor face without affecting the same face in the UI or grid.
pub fn editor_ink_weight(family: &FontFamily) -> Option<FontWeight> {
    let FontFamily::Name(name) = family else {
        return None;
    };
    match name.strip_prefix(EDITOR_WEIGHT_PREFIX)?.rsplit_once(' ')?.1 {
        "Light" => Some(FontWeight::Light),
        "Regular" => Some(FontWeight::Regular),
        "Semibold" => Some(FontWeight::Semibold),
        "Bold" => Some(FontWeight::Bold),
        _ => None,
    }
}

pub(super) fn family(base: &FontFamily, weight: FontWeight) -> FontFamily {
    let base_name = match base {
        FontFamily::Proportional => PROPORTIONAL_FONT,
        FontFamily::Monospace => "DBear monospace",
        FontFamily::Name(name) => match name.as_ref() {
            PROPORTIONAL_FONT | SEMIBOLD_FONT | "Semibold" => PROPORTIONAL_FONT,
            EDITOR_FONT => EDITOR_FONT,
            SCRIPT_FONT => SCRIPT_FONT,
            _ => return base.clone(),
        },
    };
    let weight_name = match weight {
        FontWeight::Default => return base.clone(),
        FontWeight::Light => "Light",
        FontWeight::Regular => "Regular",
        FontWeight::Semibold => "Semibold",
        FontWeight::Bold => "Bold",
    };
    FontFamily::Name(format!("{base_name} {weight_name}").into())
}

pub(super) fn available(ctx: &Context, base: &FontFamily, weight: FontWeight) -> bool {
    if weight == FontWeight::Default {
        return true;
    }
    let weighted = family(base, weight);
    weighted != *base
        && ctx.data(|data| {
            data.get_temp::<Arc<FontDefinitions>>(Id::NULL)
                .is_some_and(|fonts| fonts.families.contains_key(&weighted))
        })
}

pub(super) fn install(fonts: &mut FontDefinitions) {
    #[cfg(windows)]
    load_windows_faces(fonts);

    let proportional = FontFamily::Proportional;
    if fonts.font_data.contains_key("segoeui.ttf") {
        for (weight, face) in [
            (FontWeight::Light, "segoeuil.ttf"),
            (FontWeight::Regular, "segoeui.ttf"),
            (FontWeight::Semibold, "seguisb.ttf"),
            (FontWeight::Bold, "segoeuib.ttf"),
        ] {
            register(fonts, &proportional, weight, face);
        }
    } else {
        register(fonts, &proportional, FontWeight::Light, "Ubuntu-Light");
    }

    let monospace = FontFamily::Monospace;
    if fonts.font_data.contains_key("consola.ttf") {
        register(fonts, &monospace, FontWeight::Regular, "consola.ttf");
        register(fonts, &monospace, FontWeight::Bold, "consolab.ttf");
    } else {
        register(fonts, &monospace, FontWeight::Regular, "Hack");
    }

    let editor = named(EDITOR_FONT);
    let script = named(SCRIPT_FONT);
    register(fonts, &editor, FontWeight::Light, EDITOR_FONT);
    register(fonts, &script, FontWeight::Light, SCRIPT_FONT);
    for (weight, face, bytes) in [
        (
            FontWeight::Regular,
            "JetBrainsMonoNL-Regular.ttf",
            &include_bytes!("../../../assets/fonts/JetBrainsMonoNL-Regular.ttf")[..],
        ),
        (
            FontWeight::Semibold,
            "JetBrainsMonoNL-SemiBold.ttf",
            &include_bytes!("../../../assets/fonts/JetBrainsMonoNL-SemiBold.ttf")[..],
        ),
        (
            FontWeight::Bold,
            "JetBrainsMonoNL-Bold.ttf",
            &include_bytes!("../../../assets/fonts/JetBrainsMonoNL-Bold.ttf")[..],
        ),
    ] {
        fonts
            .font_data
            .insert(face.into(), FontData::from_static(bytes).into());
        register(fonts, &editor, weight, face);
        register(fonts, &script, weight, face);
    }
}

fn register(fonts: &mut FontDefinitions, base: &FontFamily, weight: FontWeight, face: &str) {
    if fonts.font_data.contains_key(face) {
        let mut faces = fonts.families[base].clone();
        faces.retain(|name| name != face);
        faces.insert(0, face.into());
        let weighted = family(base, weight);
        fonts
            .families
            .insert(editor_family(&weighted), faces.clone());
        fonts.families.insert(weighted, faces);
    }
}

#[cfg(windows)]
fn load_windows_faces(fonts: &mut FontDefinitions) {
    let Some(windir) = std::env::var_os("WINDIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(windir).join("Fonts");
    for file in ["segoeuil.ttf", "segoeuib.ttf", "consolab.ttf"] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts
                .font_data
                .insert(file.into(), FontData::from_owned(bytes).into());
        }
    }
}
