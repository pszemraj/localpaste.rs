//! Theme constants and one-time style application for the egui app.

use super::LocalPasteApp;
use eframe::egui::{
    self, style::WidgetVisuals, Color32, CornerRadius, FontData, FontDefinitions, FontFamily,
    FontId, Margin, RichText, Stroke, TextStyle, Visuals,
};
use tracing::warn;

/// Primary app background color.
pub(super) const COLOR_BG_PRIMARY: Color32 = Color32::from_rgb(0x0d, 0x11, 0x17);
/// Secondary panel background color.
pub(super) const COLOR_BG_SECONDARY: Color32 = Color32::from_rgb(0x16, 0x1b, 0x22);
/// Elevated widget background color.
pub(super) const COLOR_BG_TERTIARY: Color32 = Color32::from_rgb(0x21, 0x26, 0x29);
/// Primary foreground text color.
pub(super) const COLOR_TEXT_PRIMARY: Color32 = Color32::from_rgb(0xc9, 0xd1, 0xd9);
/// Secondary text color for supporting UI copy.
pub(super) const COLOR_TEXT_SECONDARY: Color32 = Color32::from_rgb(0x8b, 0x94, 0x9e);
/// Muted text color for low-priority labels.
pub(super) const COLOR_TEXT_MUTED: Color32 = Color32::from_rgb(0x6e, 0x76, 0x81);
/// Accent color used for orange text and link treatments.
pub(super) const COLOR_ACCENT_TEXT: Color32 = Color32::from_rgb(0xD0, 0x84, 0x3A);
/// Matte accent color used for larger filled surfaces and active controls.
pub(super) const COLOR_ACCENT_SURFACE: Color32 = Color32::from_rgb(0xB8, 0x67, 0x24);
/// Hover accent color for interactive controls.
pub(super) const COLOR_ACCENT_SURFACE_HOVER: Color32 = Color32::from_rgb(0xC3, 0x74, 0x31);
/// Muted burnt-orange used for large modal title bars.
pub(super) const COLOR_MODAL_CHROME: Color32 = Color32::from_rgb(0x8A, 0x52, 0x2A);
/// Selection outline color.
pub(super) const COLOR_SELECTION_STROKE: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);
/// Selection fill color as RGBA bytes.
pub(super) const COLOR_SELECTION_FILL_RGBA: [u8; 4] = [0x3B, 0x82, 0xF6, 0x55];
/// Border/stroke color for panels and widgets.
pub(super) const COLOR_BORDER: Color32 = Color32::from_rgb(0x30, 0x36, 0x3d);
/// Diff row tint for removed lines: red `#F85149` at 15% over `COLOR_BG_PRIMARY`.
pub(super) const COLOR_DIFF_REMOVED_BG: Color32 = Color32::from_rgb(0x30, 0x1b, 0x1e);
/// Diff row tint for added lines: green `#2EA043` at 15% over `COLOR_BG_PRIMARY`.
pub(super) const COLOR_DIFF_ADDED_BG: Color32 = Color32::from_rgb(0x12, 0x26, 0x1e);
/// Font family key for bundled 0xProto typeface.
pub(super) const FONT_0XPROTO: &str = "0xProto";
/// Custom font family key used by the editor text style.
pub(super) const EDITOR_FONT_FAMILY: &str = "Editor";
/// Text style name used by editor rendering paths.
pub(super) const EDITOR_TEXT_STYLE: &str = "Editor";
const FONT_0XPROTO_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/fonts/0xProto/0xProto-Regular-NL.ttf"
));

fn selection_fill_color() -> Color32 {
    Color32::from_rgba_unmultiplied(
        COLOR_SELECTION_FILL_RGBA[0],
        COLOR_SELECTION_FILL_RGBA[1],
        COLOR_SELECTION_FILL_RGBA[2],
        COLOR_SELECTION_FILL_RGBA[3],
    )
}

/// Copies `base_style` with the muted burnt-orange modal chrome in the `active` and
/// `open` widget visuals, which egui uses for a floating window's title bar.
///
/// # Arguments
/// - `base_style`: The app style to derive the chrome from.
///
/// # Returns
/// The style that floating windows are shown with.
pub(super) fn modal_chrome_style(base_style: &egui::Style) -> egui::Style {
    let mut style = base_style.clone();
    style.visuals.widgets.active = WidgetVisuals {
        bg_fill: COLOR_MODAL_CHROME,
        weak_bg_fill: COLOR_MODAL_CHROME,
        bg_stroke: Stroke::new(1.0, COLOR_MODAL_CHROME),
        ..style.visuals.widgets.active
    };
    style.visuals.widgets.open = WidgetVisuals {
        bg_fill: COLOR_MODAL_CHROME,
        weak_bg_fill: COLOR_MODAL_CHROME,
        bg_stroke: Stroke::new(1.0, COLOR_MODAL_CHROME),
        ..style.visuals.widgets.open
    };
    style
}

/// Placeholder text for text inputs, rendered in the muted text token.
pub(super) trait MutedHintExt {
    /// Sets placeholder text that renders in [`COLOR_TEXT_MUTED`] rather than body text.
    ///
    /// # Arguments
    /// - `text`: Placeholder shown while the input is empty.
    ///
    /// # Returns
    /// The input with its placeholder configured.
    fn muted_hint(self, text: impl Into<String>) -> Self;
}

impl MutedHintExt for egui::TextEdit<'_> {
    // The theme's `override_text_color` is baked into plain-string hints, so a
    // raw `hint_text` renders at body brightness. Weak rich text resolves to the
    // theme's `weak_text_color` instead; this is the one sanctioned call site.
    #[allow(clippy::disallowed_methods)]
    fn muted_hint(self, text: impl Into<String>) -> Self {
        self.hint_text(RichText::new(text).weak())
    }
}

/// Append installed fonts for scripts missing from the bundled faces. Keep
/// them last so ordinary code retains its fixed-width metrics.
fn add_system_fallbacks(fonts: &mut FontDefinitions) {
    #[cfg(target_os = "macos")]
    let candidates = [
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
        "/System/Library/Fonts/GeezaPro.ttc",
        "/System/Library/Fonts/SFHebrew.ttf",
        "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        "/System/Library/Fonts/Kohinoor.ttc",
        "/System/Library/Fonts/ThonburiUI.ttc",
        "/System/Library/Fonts/Apple Symbols.ttf",
    ];
    #[cfg(target_os = "windows")]
    let candidates = [
        "msyh.ttc",
        "msgothic.ttc",
        "segoeui.ttf",
        "arial.ttf",
        "malgun.ttf",
        "nirmala.ttf",
        "leelawui.ttf",
        "seguisym.ttf",
    ];
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansHebrew-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansDevanagari-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
    ];
    static FALLBACKS: std::sync::OnceLock<Vec<(&str, std::sync::Arc<FontData>)>> =
        std::sync::OnceLock::new();
    let installed = FALLBACKS.get_or_init(|| {
        candidates
            .into_iter()
            .filter_map(|name| {
                #[cfg(target_os = "windows")]
                let path = std::path::PathBuf::from(std::env::var_os("WINDIR")?)
                    .join("Fonts")
                    .join(name);
                #[cfg(not(target_os = "windows"))]
                let path = name;
                let bytes = std::fs::read(path).ok()?;
                Some((name, FontData::from_owned(bytes).into()))
            })
            .collect()
    });
    for (name, data) in installed {
        fonts.font_data.insert((*name).into(), data.clone());
        for names in fonts.families.values_mut() {
            names.push((*name).into());
        }
    }
}

impl LocalPasteApp {
    /// Applies LocalPaste UI theme/fonts once per app lifetime.
    pub(crate) fn ensure_style(&mut self, ctx: &egui::Context) {
        if self.style_applied {
            return;
        }

        // LocalPaste has one dark palette. Select its slot before installing the
        // style so the first native system-theme update cannot replace it.
        ctx.set_theme(egui::ThemePreference::Dark);
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            FONT_0XPROTO.to_string(),
            FontData::from_static(FONT_0XPROTO_BYTES).into(),
        );
        let editor_family = FontFamily::Name(EDITOR_FONT_FAMILY.into());
        // Virtual editor wrap/cursor math assumes fixed-width glyphs. Keep fallback chain
        // aligned with the monospace family to avoid proportional-font drift.
        let mut editor_fallback_fonts = vec![FONT_0XPROTO.to_string()];
        if let Some(monospace_fonts) = fonts.families.get(&FontFamily::Monospace).cloned() {
            for font_name in monospace_fonts {
                if !editor_fallback_fonts
                    .iter()
                    .any(|existing| existing == &font_name)
                {
                    editor_fallback_fonts.push(font_name);
                }
            }
        }
        fonts
            .families
            .insert(editor_family.clone(), editor_fallback_fonts);
        let editor_font_ready = fonts.font_data.contains_key(FONT_0XPROTO);
        if !editor_font_ready {
            warn!("0xProto font missing; falling back to monospace in editor");
        }
        // egui rasterizes outlines. A bitmap-only system emoji font can
        // provide a character mapping yet leave a blank cell.
        let emoji = FontData::from_static(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/NotoEmoji/NotoEmoji.ttf"
        )));
        fonts.font_data.insert("Noto Emoji".into(), emoji.into());
        for names in fonts.families.values_mut() {
            names.push("Noto Emoji".into());
        }
        add_system_fallbacks(&mut fonts);
        ctx.set_fonts(fonts);

        let mut style = (*ctx.global_style()).clone();
        style.visuals = Visuals::dark();
        style.visuals.override_text_color = Some(COLOR_TEXT_PRIMARY);
        // Placeholders and other weak text use the muted token; see `MutedHintExt`.
        style.visuals.weak_text_color = Some(COLOR_TEXT_MUTED);
        style.visuals.window_fill = COLOR_BG_PRIMARY;
        style.visuals.panel_fill = COLOR_BG_SECONDARY;
        style.visuals.extreme_bg_color = COLOR_BG_PRIMARY;
        style.visuals.faint_bg_color = COLOR_BG_TERTIARY;
        style.visuals.window_stroke = Stroke::new(1.0, COLOR_BORDER);
        style.visuals.hyperlink_color = COLOR_ACCENT_TEXT;
        style.visuals.selection.bg_fill = selection_fill_color();
        style.visuals.selection.stroke = Stroke::new(1.0, COLOR_SELECTION_STROKE);
        style.visuals.text_edit_bg_color = Some(COLOR_BG_TERTIARY);

        style.visuals.widgets.noninteractive = WidgetVisuals {
            bg_fill: COLOR_BG_SECONDARY,
            weak_bg_fill: COLOR_BG_SECONDARY,
            bg_stroke: Stroke::new(1.0, COLOR_BORDER),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, COLOR_TEXT_SECONDARY),
            expansion: 0.0,
        };
        style.visuals.widgets.inactive = WidgetVisuals {
            bg_fill: COLOR_BG_TERTIARY,
            weak_bg_fill: COLOR_BG_TERTIARY,
            bg_stroke: Stroke::new(1.0, COLOR_BORDER),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, COLOR_TEXT_PRIMARY),
            expansion: 0.0,
        };
        style.visuals.widgets.hovered = WidgetVisuals {
            bg_fill: COLOR_ACCENT_SURFACE_HOVER,
            weak_bg_fill: COLOR_ACCENT_SURFACE_HOVER,
            bg_stroke: Stroke::new(1.0, COLOR_ACCENT_SURFACE_HOVER),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, Color32::WHITE),
            expansion: 0.5,
        };
        style.visuals.widgets.active = WidgetVisuals {
            bg_fill: COLOR_ACCENT_SURFACE,
            weak_bg_fill: COLOR_ACCENT_SURFACE,
            bg_stroke: Stroke::new(1.0, COLOR_ACCENT_SURFACE),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, Color32::WHITE),
            expansion: 0.5,
        };
        style.visuals.widgets.open = WidgetVisuals {
            bg_fill: COLOR_ACCENT_SURFACE,
            weak_bg_fill: COLOR_ACCENT_SURFACE,
            bg_stroke: Stroke::new(1.0, COLOR_ACCENT_SURFACE),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, Color32::WHITE),
            expansion: 0.0,
        };

        style.spacing.window_margin = Margin::same(12);
        style.spacing.button_padding = egui::vec2(14.0, 8.0);
        style.spacing.item_spacing = egui::vec2(12.0, 8.0);
        style.spacing.interact_size.y = 34.0;
        style.spacing.text_edit_width = 280.0;
        style.spacing.indent = 18.0;
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.combo_width = 220.0;

        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(24.0, FontFamily::Proportional),
        );
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(16.0, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(15.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(15.0, FontFamily::Monospace),
        );
        style.text_styles.insert(
            TextStyle::Name(EDITOR_TEXT_STYLE.into()),
            FontId::new(
                15.0,
                if editor_font_ready {
                    FontFamily::Name(EDITOR_FONT_FAMILY.into())
                } else {
                    FontFamily::Monospace
                },
            ),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        );

        ctx.set_global_style(style);
        self.style_applied = true;
    }
}

/// Applies the spacing shared by the toolbar and Find.
///
/// # Arguments
/// - `ui`: Row to configure.
/// - `height`: Control height in points.
pub(super) fn apply_compact_editor_row_spacing(ui: &mut egui::Ui, height: f32) {
    let spacing = &mut ui.style_mut().spacing;
    spacing.button_padding = egui::vec2(8.0, 4.0);
    spacing.item_spacing = egui::vec2(8.0, 6.0);
    spacing.interact_size.y = height;
}
