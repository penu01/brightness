use eframe::egui::{self, Color32, FontData, FontDefinitions, Stroke, Theme};
use std::path::PathBuf;
use windows::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
    COLOR_WINDOWTEXT, SYS_COLOR_INDEX,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    pub panel: Color32,
    pub border: Color32,
    pub footer: Color32,
    pub hover: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub accent: Color32,
    pub active: Color32,
    pub warning_background: Color32,
    pub warning: Color32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Appearance {
    pub palette: Palette,
    theme: Theme,
    selection: Color32,
    selected_text: Color32,
    control: Color32,
    disabled: Color32,
    high_contrast: bool,
}

impl Appearance {
    pub fn system(ctx: &egui::Context) -> Self {
        let theme = ctx.system_theme().unwrap_or_else(|| ctx.theme());
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        // SAFETY: SPI_GETHIGHCONTRAST writes a HIGHCONTRASTW to this initialized buffer.
        let result = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        if result.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
            Self::contrast(theme)
        } else {
            Self::standard(theme)
        }
    }

    pub(super) fn standard(theme: Theme) -> Self {
        let rgb = Color32::from_rgb;
        let gray = Color32::from_gray;
        let (palette, control, selected_text, disabled) = match theme {
            Theme::Light => (
                Palette {
                    panel: gray(249),
                    border: gray(194),
                    footer: gray(243),
                    hover: gray(229),
                    text: gray(27),
                    secondary: gray(82),
                    accent: rgb(0, 82, 155),
                    active: rgb(222, 236, 249),
                    warning_background: rgb(255, 244, 211),
                    warning: rgb(113, 64, 0),
                },
                gray(135),
                Color32::WHITE,
                gray(100),
            ),
            Theme::Dark => (
                Palette {
                    panel: gray(31),
                    border: rgb(62, 62, 66),
                    footer: gray(24),
                    hover: rgb(48, 48, 52),
                    text: gray(245),
                    secondary: rgb(174, 174, 182),
                    accent: rgb(96, 205, 255),
                    active: rgb(34, 62, 78),
                    warning_background: rgb(54, 42, 22),
                    warning: rgb(252, 211, 77),
                },
                gray(105),
                gray(22),
                gray(158),
            ),
        };
        Self {
            palette,
            theme,
            selection: palette.accent,
            selected_text,
            control,
            disabled,
            high_contrast: false,
        }
    }

    fn contrast(theme: Theme) -> Self {
        let panel = system_color(COLOR_WINDOW);
        let text = system_color(COLOR_WINDOWTEXT);
        Self {
            palette: Palette {
                panel,
                border: text,
                footer: panel,
                hover: panel,
                text,
                secondary: text,
                accent: text,
                active: panel,
                warning_background: panel,
                warning: text,
            },
            theme,
            selection: system_color(COLOR_HIGHLIGHT),
            selected_text: system_color(COLOR_HIGHLIGHTTEXT),
            control: text,
            disabled: system_color(COLOR_GRAYTEXT),
            high_contrast: true,
        }
    }

    pub fn apply(self, ctx: &egui::Context) {
        let colors = self.palette;
        let mut style = (*ctx.style_of(self.theme)).clone();
        let mut visuals = match self.theme {
            Theme::Light => egui::Visuals::light(),
            Theme::Dark => egui::Visuals::dark(),
        };
        visuals.panel_fill = colors.panel;
        visuals.window_fill = colors.panel;
        visuals.faint_bg_color = colors.hover;
        visuals.extreme_bg_color = colors.panel;
        visuals.selection.bg_fill = self.selection;
        visuals.selection.stroke = Stroke::new(1.0_f32, self.selected_text);
        visuals.hyperlink_color = colors.accent;
        visuals.warn_fg_color = colors.warning;
        visuals.error_fg_color = colors.warning;
        visuals.window_stroke = Stroke::new(1.0_f32, colors.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, colors.text);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, colors.border);
        visuals.widgets.inactive.bg_fill = self.control;
        visuals.widgets.inactive.weak_bg_fill = colors.footer;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.control);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.5_f32, colors.text);
        visuals.widgets.hovered.bg_fill = self.control;
        visuals.widgets.hovered.weak_bg_fill = colors.hover;
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, colors.text);
        visuals.widgets.active.bg_fill = self.selection;
        visuals.widgets.active.weak_bg_fill = colors.active;
        visuals.widgets.active.fg_stroke = Stroke::new(2.0_f32, colors.text);
        visuals.widgets.open = visuals.widgets.hovered;
        if self.high_contrast {
            visuals.widgets.active.bg_fill = colors.panel;
            for widget in [
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
                &mut visuals.widgets.open,
            ] {
                widget.bg_stroke = Stroke::new(1.0_f32, colors.border);
            }
        }
        visuals.slider_trailing_fill = true;
        style.visuals = visuals;
        style.spacing.slider_rail_height = 5.0;
        style.spacing.interact_size.y = 22.0;
        // Avoid delayed paint timers after the flyout has been hidden.
        style.animation_time = 0.0;
        ctx.set_style_of(self.theme, style);
    }

    pub fn disabled_text(self) -> Color32 {
        self.disabled
    }
}

fn system_color(index: SYS_COLOR_INDEX) -> Color32 {
    // SAFETY: The color index is a Win32 constant and GetSysColor takes no pointers.
    let [red, green, blue, _] = unsafe { GetSysColor(index) }.to_le_bytes();
    Color32::from_rgb(red, green, blue)
}

pub(super) fn load_system_font(ctx: &egui::Context) {
    let Some(windows) = std::env::var_os("SystemRoot") else {
        return;
    };
    let fonts_dir = PathBuf::from(windows).join("Fonts");
    let Some(data) = ["SegUIVar.ttf", "segoeui.ttf"]
        .into_iter()
        .find_map(|file| std::fs::read(fonts_dir.join(file)).ok())
    else {
        return;
    };
    let mut fonts = FontDefinitions::default();
    let name = "Windows UI".to_owned();
    fonts
        .font_data
        .insert(name.clone(), FontData::from_owned(data).into());
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, name);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flyout_palette_follows_system_appearance_changes() {
        let ctx = egui::Context::default();
        let mut backgrounds = Vec::new();
        for theme in [Theme::Light, Theme::Dark, Theme::Light] {
            let input = egui::RawInput {
                system_theme: Some(theme),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                Appearance::standard(ctx.system_theme().unwrap()).apply(ctx);
                assert_eq!(ctx.style().visuals.dark_mode, theme == Theme::Dark);
                backgrounds.push(ctx.style().visuals.panel_fill);
            });
        }
        assert_ne!(backgrounds[0], backgrounds[1]);
        assert_eq!(backgrounds[0], backgrounds[2]);
    }
}
