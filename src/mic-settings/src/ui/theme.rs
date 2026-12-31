//! The look of `docs/design/`: its fonts and its two theme sets, built into the program.

use std::borrow::Cow;

use anyhow::Context as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::{App, Window};
use tracing::warn;

const NORMAL_SET: &str = include_str!("../../assets/theme.json");
const HIGH_CONTRAST_SET: &str = include_str!("../../assets/theme-contrast.json");

const FONTS: [&[u8]; 8] = [
    include_bytes!("../../assets/fonts/geist/Geist-Regular.ttf"),
    include_bytes!("../../assets/fonts/geist/Geist-Medium.ttf"),
    include_bytes!("../../assets/fonts/geist/Geist-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/geist/Geist-Bold.ttf"),
    include_bytes!("../../assets/fonts/geist-mono/GeistMono-Regular.ttf"),
    include_bytes!("../../assets/fonts/geist-mono/GeistMono-Medium.ttf"),
    include_bytes!("../../assets/fonts/geist-mono/GeistMono-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/geist-mono/GeistMono-Bold.ttf"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contrast {
    Normal,
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only Windows tells us about it")
    )]
    High,
}

impl Contrast {
    /// The names of the light and the dark theme.
    fn themes(self) -> [&'static str; 2] {
        match self {
            Self::Normal => ["mic-settings Light", "mic-settings Dark"],
            Self::High => ["mic-settings Contrast Light", "mic-settings Contrast Dark"],
        }
    }
}

/// Call this before the first window, which already needs the fonts.
pub fn install(cx: &mut App) -> anyhow::Result<()> {
    cx.text_system()
        .add_fonts(FONTS.map(Cow::Borrowed).into())
        .context("could not load the built-in fonts")?;
    for set in [NORMAL_SET, HIGH_CONTRAST_SET] {
        ThemeRegistry::global_mut(cx)
            .load_themes_from_str(set)
            .context("could not load the built-in themes")?;
    }

    use_contrast(system_contrast(), cx)
}

/// Follows the light and the dark mode of the system while the window is open.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    window
        .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
        .detach();
}

/// The look of the main button. Kit keeps it primary while another window is in front.
pub fn main_button(window: &Window) -> ButtonVariant {
    if window.is_window_active() {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Default
    }
}

/// Reads what the system doesn't announce, so call it when the window comes to the front.
pub fn read_system_again(cx: &mut App) {
    gpui_kit::base::apply_system_reduce_motion(cx);
    if let Err(error) = use_contrast(system_contrast(), cx) {
        warn!("could not change the contrast: {error:#}");
    }
}

fn use_contrast(contrast: Contrast, cx: &mut App) -> anyhow::Result<()> {
    let [light, dark] = contrast.themes().map(|name| {
        let theme = ThemeRegistry::global(cx).themes().get(name).cloned();
        theme.with_context(|| format!("the theme {name} is missing"))
    });
    let (light, dark) = (light?, dark?);
    if Theme::global(cx).light_theme.name == light.name {
        return Ok(());
    }

    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    let mode = Theme::global(cx).mode;
    Theme::change(mode, None, cx);

    Ok(())
}

#[cfg(windows)]
fn system_contrast() -> Contrast {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW};

    let mut setting = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: the pointer is to a struct of the kind this action fills, with its size set.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            setting.cbSize,
            Some((&raw mut setting).cast()),
            Default::default(),
        )
    };

    if read.is_ok() && setting.dwFlags.contains(HCF_HIGHCONTRASTON) {
        Contrast::High
    } else {
        Contrast::Normal
    }
}

/// Always the normal theme on Linux, where the setting isn't read yet.
#[cfg(not(windows))]
fn system_contrast() -> Contrast {
    Contrast::Normal
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::ThemeMode;
    use gpui_kit::{TestAppContext, rgb};

    use super::*;

    fn contains_name(font: &[u8], family: &str) -> bool {
        // The name table holds its text as big-endian UTF-16.
        let name: Vec<u8> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
        font.windows(name.len()).any(|bytes| bytes == name)
    }

    #[test]
    fn the_built_in_themes_are_the_ones_of_the_design() {
        let design = include_str!("../../../../docs/design/theme.json");
        let high_contrast_design = include_str!("../../../../docs/design/theme-contrast.json");

        assert_eq!(NORMAL_SET, design);
        assert_eq!(HIGH_CONTRAST_SET, high_contrast_design);
    }

    #[test]
    fn the_built_in_fonts_hold_the_families_of_the_themes() {
        for set in [NORMAL_SET, HIGH_CONTRAST_SET] {
            assert!(set.contains(r#""font.family": "Geist""#));
            assert!(set.contains(r#""mono_font.family": "Geist Mono""#));
        }

        let (text, mono) = FONTS.split_at(4);
        assert!(text.iter().all(|font| contains_name(font, "Geist")));
        assert!(!text.iter().any(|font| contains_name(font, "Geist Mono")));
        assert!(mono.iter().all(|font| contains_name(font, "Geist Mono")));
    }

    #[test]
    fn both_font_licences_are_kept() {
        for licence in [
            include_str!("../../assets/fonts/geist/OFL.txt"),
            include_str!("../../assets/fonts/geist-mono/OFL.txt"),
        ] {
            assert!(licence.contains("SIL OPEN FONT LICENSE Version 1.1"));
        }
    }

    #[gpui_kit::test]
    fn each_contrast_and_mode_has_its_own_theme(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            install(cx).unwrap();
            let border = |contrast, mode, cx: &mut App| {
                use_contrast(contrast, cx).unwrap();
                Theme::change(mode, None, cx);
                assert_eq!(Theme::global(cx).font_family, "Geist");
                Theme::global(cx).border
            };

            let borders = [
                border(Contrast::Normal, ThemeMode::Light, cx),
                border(Contrast::Normal, ThemeMode::Dark, cx),
                border(Contrast::High, ThemeMode::Light, cx),
                border(Contrast::High, ThemeMode::Dark, cx),
            ];

            let expected = [0xDADADA, 0x303030, 0x8F8F8F, 0x707070];
            assert_eq!(borders, expected.map(|color| rgb(color).into()));
        });
    }
}
