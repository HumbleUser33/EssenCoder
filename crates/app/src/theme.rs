//! Every look decision of the app in one file: the dark palette, the fonts,
//! the spacing rhythm. `apply()` runs once at startup, before the first frame.
//!
//! Two facts about egui 0.38 shaped this module, both read from its source:
//!
//! - `RichText::strong()` only picks a stronger **colour**. egui has no bold:
//!   `FontId` carries a size and a family, and its own comment says
//!   `TODO(emilk): weight (bold)`. Real weight therefore needs a second font
//!   file, loaded under its own `FontFamily::Name` and reached through a
//!   `TextStyle::Name` (`STRONG_STYLE`, used by [`strong`]). A page that calls
//!   `.strong()` gets brighter text, not heavier text.
//! - `Visuals::selection.bg_fill` is not only the text highlight: `ProgressBar`
//!   and `Slider` paint their fill with it, and the derived "active" widget
//!   state uses it too. That one field is the app's accent.
//!
//! The palette follows the icon: a night-blue surface ramp (never neutral
//! grey, so the window reads as designed), one amber accent, and red/orange
//! kept for failures - the orange sits clearly redder than the amber so a
//! warning cannot be mistaken for the accent.

use eframe::egui;
use eframe::egui::style::{WidgetVisuals, Widgets};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- palette --

/// Text fields, progress rails, the sidebar: the deepest surface.
pub const BG_DEEPEST: egui::Color32 = egui::Color32::from_rgb(13, 17, 23);
/// Panels, the page background.
const BG_PANEL: egui::Color32 = egui::Color32::from_rgb(21, 26, 34);
/// Raised blocks: cards, inactive buttons, popups.
const BG_RAISED: egui::Color32 = egui::Color32::from_rgb(28, 35, 45);
const BG_HOVERED: egui::Color32 = egui::Color32::from_rgb(38, 47, 60);
const BG_ACTIVE: egui::Color32 = egui::Color32::from_rgb(50, 61, 77);
const BORDER: egui::Color32 = egui::Color32::from_rgb(46, 56, 71);
const BORDER_STRONG: egui::Color32 = egui::Color32::from_rgb(72, 85, 104);

/// Labels on a panel.
const TEXT: egui::Color32 = egui::Color32::from_rgb(211, 219, 229);
/// What `.strong()` means in 0.38 (see the module doc): the brightest value.
pub const TEXT_STRONG: egui::Color32 = egui::Color32::from_rgb(242, 245, 249);

/// The amber of the EssenCoder icon.
const ACCENT: egui::Color32 = egui::Color32::from_rgb(232, 174, 80);
/// Amber darkened enough to keep light text readable on top of it: this is
/// what sliders, progress bars, selected rows and pressed widgets paint.
const ACCENT_FILL: egui::Color32 = egui::Color32::from_rgb(176, 122, 40);

/// Warning and failure. `WARN` is deliberately redder than `ACCENT`, so an
/// alert cannot be mistaken for the accent colour.
const WARN: egui::Color32 = egui::Color32::from_rgb(242, 130, 62);
const DANGER: egui::Color32 = egui::Color32::from_rgb(232, 92, 100);

// ------------------------------------------------------------------ fonts --

/// The heavier text style, reached through `FontFamily::Name(FONT_FAMILY_STRONG)`.
pub const STRONG_STYLE: &str = "strong";
/// The name of the semibold family in [`egui::FontDefinitions`].
pub const FONT_FAMILY_STRONG: &str = "Segoe UI Semibold";

fn fonts_dir() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    PathBuf::from(root).join("Fonts")
}

/// Read a Windows font file, `None` on any problem. A font that cannot be
/// parsed must not reach egui (it panics on one), so the header is checked.
fn read_font(dir: &Path, file: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(dir.join(file)).ok()?;
    if bytes.starts_with(b"\x00\x01\x00\x00")
        || bytes.starts_with(b"OTTO")
        || bytes.starts_with(b"true")
    {
        Some(bytes)
    } else {
        None
    }
}

/// Segoe UI for everything readable, Cascadia Mono (or Consolas) for the
/// command lines and the log, and the system's semibold for real weight.
/// Anything missing simply leaves egui's bundled font in place: a look
/// regression, never a failure. Returns one line for the app log.
fn apply_fonts(ctx: &egui::Context) -> String {
    let dir = fonts_dir();
    let mut definitions = egui::FontDefinitions::default();
    let mut loaded = Vec::new();

    if let Some(regular) = read_font(&dir, "segoeui.ttf") {
        definitions.font_data.insert(
            "segoe-ui".into(),
            std::sync::Arc::new(egui::FontData::from_owned(regular)),
        );
        // Prepend, never replace: the bundled emoji/icon fonts stay behind it,
        // and egui's `special_emojis` exist only in those.
        if let Some(family) = definitions
            .families
            .get_mut(&egui::FontFamily::Proportional)
        {
            family.insert(0, "segoe-ui".into());
        }
        loaded.push("Segoe UI".to_string());
    }

    // Semibold only makes sense when the regular face loaded: the two belong
    // together, and the fallbacks below are the regular family's own chain.
    if loaded.contains(&"Segoe UI".to_string()) {
        if let Some(semibold) = read_font(&dir, "segoeuiz.ttf") {
            definitions.font_data.insert(
                "segoe-ui-semibold".into(),
                std::sync::Arc::new(egui::FontData::from_owned(semibold)),
            );
            let mut family = vec!["segoe-ui-semibold".to_string()];
            if let Some(proportional) = definitions.families.get(&egui::FontFamily::Proportional) {
                family.extend(proportional.iter().skip(1).cloned());
            }
            definitions
                .families
                .insert(egui::FontFamily::Name(FONT_FAMILY_STRONG.into()), family);
            loaded.push("Segoe UI Semibold".to_string());
        }
    }

    for (key, file, label) in [
        ("cascadia-mono", "CascadiaMono.ttf", "Cascadia Mono"),
        ("consolas", "consola.ttf", "Consolas"),
    ] {
        if let Some(bytes) = read_font(&dir, file) {
            definitions.font_data.insert(
                key.into(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            if let Some(family) = definitions.families.get_mut(&egui::FontFamily::Monospace) {
                family.insert(0, key.into());
            }
            loaded.push(label.to_string());
            break;
        }
    }

    ctx.set_fonts(definitions);
    if loaded.is_empty() {
        "interface font: egui's bundled font (no Windows font file found)".to_string()
    } else {
        format!("interface font: {}", loaded.join(" + "))
    }
}

// ----------------------------------------------------------------- styles --

/// One widget state. egui paints `bg_fill` when the pointer is over a widget
/// and `weak_bg_fill` at rest, so both are passed.
fn widget_state(
    fill: egui::Color32,
    fill_hovered: egui::Color32,
    stroke: egui::Color32,
    text: egui::Color32,
) -> WidgetVisuals {
    WidgetVisuals {
        weak_bg_fill: fill,
        bg_fill: fill_hovered,
        bg_stroke: egui::Stroke::new(1.0, stroke),
        corner_radius: egui::CornerRadius::same(6),
        fg_stroke: egui::Stroke::new(1.0, text),
        expansion: 0.0,
    }
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG_PANEL;
    v.window_fill = BG_RAISED;
    v.extreme_bg_color = BG_DEEPEST;
    // The sweep of an indeterminate progress bar rides on this colour.
    v.faint_bg_color = BG_RAISED;
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = DANGER;
    v.window_stroke = egui::Stroke::new(1.0, BORDER);
    v.window_corner_radius = egui::CornerRadius::same(8);
    // Mutated in place: egui 0.38 does not re-export `Selection` for a
    // struct literal, and these two fields are the whole accent.
    // The slider rail is otherwise identical on both sides of the handle:
    // with the trailing fill, a CRF or a strength shows its value at a glance.
    v.slider_trailing_fill = true;
    v.selection.bg_fill = ACCENT_FILL;
    v.selection.stroke = egui::Stroke::new(1.0, ACCENT);
    v.widgets = Widgets {
        noninteractive: widget_state(BG_PANEL, BG_PANEL, BORDER, TEXT),
        inactive: widget_state(BG_RAISED, BG_HOVERED, BORDER, TEXT),
        hovered: widget_state(BG_HOVERED, BG_HOVERED, BORDER_STRONG, TEXT_STRONG),
        // `active` also feeds `Visuals::strong_text_color()`, which is what
        // `.strong()` resolves to in 0.38 - see the module doc.
        active: widget_state(BG_ACTIVE, BG_ACTIVE, ACCENT, TEXT_STRONG),
        open: widget_state(BG_HOVERED, BG_HOVERED, BORDER_STRONG, TEXT_STRONG),
    };
    v
}

fn spacing() -> egui::Spacing {
    egui::Spacing {
        // egui's 4 pt vertical gap stacks controls so tightly that a page of
        // settings cannot be scanned by groups; rows need to breathe.
        item_spacing: egui::vec2(9.0, 7.0),
        window_margin: egui::Margin::same(10),
        menu_margin: egui::Margin::same(8),
        button_padding: egui::vec2(11.0, 5.0),
        indent: 16.0,
        // Hit targets: the small arrows and checkboxes were hard to catch.
        interact_size: egui::vec2(44.0, 24.0),
        slider_width: 150.0,
        slider_rail_height: 9.0,
        combo_width: 140.0,
        text_edit_width: 300.0,
        icon_width: 15.0,
        icon_width_inner: 9.0,
        icon_spacing: 5.0,
        ..Default::default()
    }
}

fn text_styles() -> std::collections::BTreeMap<egui::TextStyle, egui::FontId> {
    let mut styles = egui::Style::default().text_styles;
    let proportional = egui::FontFamily::Proportional;
    let body = 13.0;
    styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(11.5, proportional.clone()),
    );
    styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(body, proportional.clone()),
    );
    styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(body, proportional.clone()),
    );
    styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(17.0, egui::FontFamily::Name(FONT_FAMILY_STRONG.into())),
    );
    styles.insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.0));
    // The weight `.strong()` cannot give: Body's size, the semibold file.
    styles.insert(
        egui::TextStyle::Name(STRONG_STYLE.into()),
        egui::FontId::new(body, egui::FontFamily::Name(FONT_FAMILY_STRONG.into())),
    );
    styles
}

/// Apply the whole look; call once before the first frame. Returns the line
/// describing the fonts that were really loaded, for the app log.
pub fn apply(ctx: &egui::Context) -> String {
    // Dark only: every colour above (and the crop preview overlay, the amber
    // rows of the Tools page, the loupe) is designed for a dark background,
    // while egui would otherwise follow the Windows light mode.
    ctx.set_theme(egui::Theme::Dark);
    let fonts = apply_fonts(ctx);
    // Spacing and text styles go to BOTH themes, colours only to the dark
    // one: egui panics on a `TextStyle::Name` that a style does not define,
    // so a context must never be able to render text without them.
    ctx.all_styles_mut(|style| {
        style.spacing = spacing();
        style.text_styles = text_styles();
    });
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = visuals();
    });
    fonts
}

/// A `Context` carrying the app's look, for the headless render tests: the
/// real app applies the theme in `main`, and a test drawing without it would
/// both show something the user never sees and panic on the theme's
/// `TextStyle::Name` (egui resolves text styles eagerly).
#[cfg(test)]
pub fn test_context() -> egui::Context {
    let ctx = egui::Context::default();
    apply(&ctx);
    ctx
}

/// Heavier text - the bold `.strong()` does not give (see the module doc).
pub fn strong(text: impl Into<egui::RichText>) -> egui::RichText {
    text.into()
        .text_style(egui::TextStyle::Name(STRONG_STYLE.into()))
        .color(TEXT_STRONG)
}

/// A dialog or section title.
pub fn heading(text: impl Into<egui::RichText>) -> egui::RichText {
    text.into().text_style(egui::TextStyle::Heading)
}

/// Colours a page may need for a state. `warning()` and the failure colour
/// also drive egui's own `warn_fg_color` / `error_fg_color`.
pub fn danger() -> egui::Color32 {
    DANGER
}

/// The sidebar's background: one step deeper than the page, so the two read
/// as separate areas without a line between them.
pub fn sidebar_fill() -> egui::Color32 {
    BG_DEEPEST
}
