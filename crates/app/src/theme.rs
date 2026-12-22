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
/// Secondary text: a hint, a value that is there but not the point of the
/// row. Also what `.weak()` resolves to (set in `visuals`), so the two forms
/// agree - egui's own 0.6 alpha was a washed-out grey on a blue surface.
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(146, 159, 175);
/// A wall of monospace lines (the log, a command line): brighter than
/// [`TEXT_MUTED`] because it must be readable, dimmer than [`TEXT`] because
/// it must not compete with the page around it.
const TEXT_LOG: egui::Color32 = egui::Color32::from_rgb(176, 188, 201);

/// The amber of the EssenCoder icon.
const ACCENT: egui::Color32 = egui::Color32::from_rgb(232, 174, 80);
/// Amber darkened enough to keep light text readable on top of it: this is
/// what sliders, progress bars, selected rows and pressed widgets paint.
const ACCENT_FILL: egui::Color32 = egui::Color32::from_rgb(176, 122, 40);
/// Text sitting on the bright accent (a primary button): the darkest ink of
/// the palette, which is the only one with enough contrast on amber.
const ON_ACCENT: egui::Color32 = BG_DEEPEST;

/// Success ("up to date", a job that finished clean).
const OK: egui::Color32 = egui::Color32::from_rgb(106, 197, 132);
/// Warning and failure. `WARN` is deliberately redder than `ACCENT`, so an
/// alert cannot be mistaken for the accent colour.
const WARN: egui::Color32 = egui::Color32::from_rgb(242, 130, 62);
const DANGER: egui::Color32 = egui::Color32::from_rgb(232, 92, 100);

/// A neutral highlight: worth knowing, never a fault. The Video page marks
/// HDR and Dolby Vision with it - facts about the source, not verdicts. It is
/// deliberately the only cool colour in the set, so it cannot be read as any
/// of the three warm state colours or as the accent (the palette test).
const INFO: egui::Color32 = egui::Color32::from_rgb(126, 178, 224);

/// The secondary progress lanes. The main bar paints the accent, so a lane
/// must not: cool is the pre-stage bar, the green lane is the audio encode,
/// and the grain analysis lane is a muted amber of its own - clearly dimmer
/// than the accent (it runs under the main bar, they must not read as one),
/// and clearly not the warning orange: a lane is a big filled area, and a
/// big orange bar would shout "fault" where there is none. The paler cool
/// fill is what a bar with no real counter sweeps with, so an indeterminate
/// sweep never looks like a progress that stalled.
const LANE_COOL: egui::Color32 = egui::Color32::from_rgb(96, 140, 190);
const LANE_COOL_SWEEP: egui::Color32 = egui::Color32::from_rgb(120, 150, 190);
const LANE_WARM: egui::Color32 = egui::Color32::from_rgb(104, 158, 108);
const LANE_GRAIN: egui::Color32 = egui::Color32::from_rgb(188, 156, 120);

/// Lines drawn ON a picture: the crop preview's cut rectangle and loupe, the
/// border of a sample image. These are NOT UI colours - they sit on whatever
/// the movie frame holds (crushed blacks, snow, skin tones), so they are
/// chosen to survive any content, and the UI accent is deliberately not used:
/// a cut line is a ruler, not a highlight.
const OVERLAY_CUT: egui::Color32 = egui::Color32::from_rgb(255, 210, 80);
/// The same rectangle when its edges coincide with the frame's own: the crop
/// cuts are off-screen, so the line must not look like a cut.
const OVERLAY_CUT_DIM: egui::Color32 = egui::Color32::from_rgb(120, 120, 120);
/// The loupe's crosshair and its bright frame, drawn over the magnified pixels.
const OVERLAY_CROSSHAIR: egui::Color32 = egui::Color32::from_rgb(255, 90, 90);
const OVERLAY_EDGE: egui::Color32 = egui::Color32::from_rgb(200, 200, 200);
const OVERLAY_PIXEL: egui::Color32 = egui::Color32::from_rgb(0, 220, 255);
/// The border between a picture and the dark UI around it.
const PICTURE_BORDER: egui::Color32 = egui::Color32::from_rgb(110, 110, 110);

// ------------------------------------------------------------------ fonts --

/// The heavier text style, reached through `FontFamily::Name(FONT_FAMILY_STRONG)`.
pub const STRONG_STYLE: &str = "strong";
/// The title of a block: one step above body, same semibold file.
pub const TITLE_STYLE: &str = "title";
/// The name of the semibold family in [`egui::FontDefinitions`].
pub const FONT_FAMILY_STRONG: &str = "Segoe UI Semibold";

// The Phosphor glyphs the app draws. The list IS the icon budget: each name
// costs a few bytes in the binary (25 of them: 12 KB in a debug build), an
// unlisted one simply does not exist - the macro refuses it at compile time.
// Sidebar pages first, then the few actions that read better with a mark.
egui_phosphor::subset! {
    pub mod icons {
        use regular::{
            ARROWS_OUT, BOOKMARK_SIMPLE, CHECK, CLOCK_COUNTER_CLOCKWISE, CROP, ERASER, EYE,
            FILM_STRIP, FLOPPY_DISK, FOLDER_OPEN, GEAR, GRAINS, MAGIC_WAND, MINUS_CIRCLE, PAUSE,
            PLAY, PLAY_CIRCLE, PLUS_CIRCLE, SCAN, SPEAKER_HIGH, SPEEDOMETER, STACK, SUBTITLES,
            SUN, TRASH, WRENCH, X_CIRCLE,
        };
    }
}

/// Short path for the call sites: `theme::icon::WRENCH`.
pub use icons::regular as icon;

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

    // The icon font, second in the Proportional chain: the glyphs render
    // inside ordinary labels, and because the semibold family is built from
    // that chain below, they render in `theme::strong` text too (a family
    // falls back only to its own list - read in epaint's family.rs).
    icon::add_to_fonts(&mut definitions);

    // Semibold only makes sense when the regular face loaded: the two belong
    // together, and the fallbacks below are the regular family's own chain.
    if loaded.contains(&"Segoe UI".to_string()) {
        // `seguisb.ttf` is "Segoe UI Semibold" (verified in
        // HKLM\...\CurrentVersion\Fonts, and NOT `segoeuiz.ttf`, which is
        // Bold ITALIC - the screenshot caught that one). A heavier face is
        // tried in order; none found leaves `.strong()` colour-only, as egui
        // would.
        for (file, label) in [
            ("seguisb.ttf", "Segoe UI Semibold"),
            ("segoeuib.ttf", "Segoe UI Bold"),
        ] {
            if let Some(semibold) = read_font(&dir, file) {
                definitions.font_data.insert(
                    "segoe-ui-semibold".into(),
                    std::sync::Arc::new(egui::FontData::from_owned(semibold)),
                );
                let mut family = vec!["segoe-ui-semibold".to_string()];
                if let Some(proportional) =
                    definitions.families.get(&egui::FontFamily::Proportional)
                {
                    family.extend(proportional.iter().skip(1).cloned());
                }
                definitions
                    .families
                    .insert(egui::FontFamily::Name(FONT_FAMILY_STRONG.into()), family);
                loaded.push(label.to_string());
                break;
            }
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
    // `.weak()` and `muted_text()` must be the same grey-blue (see TEXT_MUTED).
    v.weak_text_color = Some(TEXT_MUTED);
    v.window_stroke = egui::Stroke::new(1.0, BORDER);
    v.window_corner_radius = egui::CornerRadius::same(8);
    // Mutated in place: egui 0.38 does not re-export `Selection` for a
    // struct literal, and these two fields are the whole accent.
    // The slider rail is otherwise identical on both sides of the handle:
    // with the trailing fill, a CRF or a strength shows its value at a glance.
    v.slider_trailing_fill = true;
    v.selection.bg_fill = ACCENT_FILL;
    // In egui 0.38 this stroke colour IS the text colour of everything
    // selected (read in the vendored source): `Style::interact_selectable`
    // paints a selected widget's text with it, `ProgressBar` falls back to
    // it for its label, and selected text inside a TextEdit is tinted by it.
    // A bar's label rides on BOTH backgrounds at once - the amber fill under
    // the progress, the dark rail beyond it - so only a light ink reads on
    // either; with ACCENT here it painted amber-on-amber (0.5.0 field bug).
    v.selection.stroke = egui::Stroke::new(1.0, TEXT_STRONG);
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
    // The step between body and a dialog title: the title of a card.
    styles.insert(
        egui::TextStyle::Name(TITLE_STYLE.into()),
        egui::FontId::new(14.5, egui::FontFamily::Name(FONT_FAMILY_STRONG.into())),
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

/// The small muted paragraph under a control (a page hint, an explanation
/// that only matters while reading closely): one widget, so notes across
/// pages read at the same size and colour and wrap instead of overflowing.
pub fn hint(ui: &mut egui::Ui, text: impl Into<egui::RichText>) {
    ui.add(egui::Label::new(text.into().weak().small()).wrap_mode(egui::TextWrapMode::Wrap));
}

/// The two 1:1-view pan sliders (Crop preview, Denoise strength picker):
/// disabled on an axis whose picture already fits, no value shown - the
/// position is not a number the user needs to read. Returns whether a
/// slider moved, so a page can react (start rendering full-frame masters).
pub fn pan_sliders(
    ui: &mut egui::Ui,
    pan_x: &mut f32,
    pan_y: &mut f32,
    wide: bool,
    tall: bool,
) -> bool {
    let mut changed = false;
    ui.add_enabled_ui(wide, |ui| {
        if ui
            .add(
                egui::Slider::new(pan_x, 0.0..=1.0)
                    .text("Pan left/right")
                    .show_value(false),
            )
            .changed()
        {
            changed = true;
        }
    });
    ui.add_enabled_ui(tall, |ui| {
        if ui
            .add(
                egui::Slider::new(pan_y, 0.0..=1.0)
                    .text("Pan up/down")
                    .show_value(false),
            )
            .changed()
        {
            changed = true;
        }
    });
    changed
}

/// The sidebar's background: one step deeper than the page, so the two read
/// as separate areas without a line between them.
pub fn sidebar_fill() -> egui::Color32 {
    BG_DEEPEST
}

// ------------------------------------------------------------- components --

/// The colours a page uses for a *state*. They are the only colours a page
/// is allowed to pick for itself: everything else (a surface, a border, text)
/// comes from egui's own visuals, so a page cannot drift out of the palette.
///
/// The meaning is fixed, because four similar warm colours read as noise:
///
/// - [`ok`] - the state is good, nothing to do ("up to date").
/// - [`warning`] - a caution the user should read but that does not stop the
///   job ("changed by hand", a cache past its friendly limit).
/// - [`danger`] - broken or refused: the job cannot run ("missing mkvmerge",
///   an `ERROR` log line).
///
/// `warning` and `danger` also drive egui's `warn_fg_color` /
/// `error_fg_color`, so egui's own widgets agree with them.
///
/// The amber accent is deliberately **not** on this list: measured, it sits
/// 49 of 441 away from the warning orange, so a message in accent colour and
/// a caution in warning colour are hard to tell apart. The accent stays what
/// the app paints for itself - a selection, a slider's filled part,
/// [`primary_button`] - and no line of status text uses it.
pub fn ok() -> egui::Color32 {
    OK
}

/// The amber accent: what the app paints for ITSELF - a selection, a
/// slider's filled part, [`primary_button`], the frame of a drop target
/// while a drag is over it. Never a state (see the palette note above:
/// it sits close to the warning orange, so no status text uses it).
pub fn accent() -> egui::Color32 {
    ACCENT
}

pub fn warning() -> egui::Color32 {
    WARN
}

pub fn danger() -> egui::Color32 {
    DANGER
}

/// A fact worth knowing about the source (HDR, Dolby Vision): not good, not
/// bad, just not ordinary. Cool, so it cannot be mistaken for a state.
pub fn info() -> egui::Color32 {
    INFO
}

/// The fill of a secondary progress lane. `live` says the bar has a real
/// counter; without one it sweeps in the paler colour.
pub fn lane_cool(live: bool) -> egui::Color32 {
    if live {
        LANE_COOL
    } else {
        LANE_COOL_SWEEP
    }
}

pub fn lane_warm() -> egui::Color32 {
    LANE_WARM
}

/// The grain analysis lane's fill: a muted amber, warm like the theme but
/// neither the main bar's fill nor the warning orange (see LANE_GRAIN).
pub fn lane_grain() -> egui::Color32 {
    LANE_GRAIN
}

/// A cut line of the crop rectangle, drawn on the frame (see the palette).
pub fn overlay_cut() -> egui::Color32 {
    OVERLAY_CUT
}

/// The crop rectangle when its edges are the frame's own edges.
pub fn overlay_cut_dim() -> egui::Color32 {
    OVERLAY_CUT_DIM
}

/// The loupe's crosshair.
pub fn overlay_crosshair() -> egui::Color32 {
    OVERLAY_CROSSHAIR
}

/// The cut-away shading *inside the loupe*: the preview's dark, lighter,
/// because the magnified pixels are the whole point of that view.
pub fn overlay_shade() -> egui::Color32 {
    egui::Color32::from_black_alpha(90)
}

/// A small dark box (the loupe's readout) floating over a movie frame.
pub fn overlay_chip() -> egui::Color32 {
    egui::Color32::from_black_alpha(170)
}

/// The loupe's outer frame, drawn over magnified pixels.
pub fn overlay_edge() -> egui::Color32 {
    OVERLAY_EDGE
}

/// The box on the exact pixel under the cursor.
pub fn overlay_pixel() -> egui::Color32 {
    OVERLAY_PIXEL
}

/// The border between a picture and the dark UI (a preview, a sample).
pub fn picture_border() -> egui::Color32 {
    PICTURE_BORDER
}

/// The frame a page is drawn in. egui's central panel puts content 8 px from
/// the window edge, which on a window this wide reads as an accident (the
/// Profiles page's first line sat right under the frame). The top margin is
/// the sidebar's, so the two columns start on one line.
pub fn page_frame(style: &egui::Style) -> egui::Frame {
    egui::Frame::central_panel(style).inner_margin(egui::Margin::symmetric(14, 12))
}

/// The colour of secondary text (a hint, "not checked yet"). The same colour
/// `.weak()` resolves to, for the cases where a `colored_label` is built.
pub fn muted_text() -> egui::Color32 {
    TEXT_MUTED
}

/// The colour of a monospace wall of text (the log).
pub fn log_text() -> egui::Color32 {
    TEXT_LOG
}

/// The title of a block, as its first line. One step above body with the
/// semibold file, so a page gains structure without a box around everything.
/// (A dialog's title is bigger: [`heading`].)
pub fn title(text: impl Into<egui::RichText>) -> egui::RichText {
    text.into()
        .text_style(egui::TextStyle::Name(TITLE_STYLE.into()))
}

/// A block's title, on its own line (see [`title`] for a title that stays in
/// a row, with a weak hint after it).
pub fn section_header(ui: &mut egui::Ui, text: impl Into<egui::RichText>) {
    ui.label(title(text));
}

/// A raised block that groups related controls, with a chosen border colour:
/// the normal case is [`card`], a state colour marks a block that needs
/// attention (`card_with(ui, theme::warning(), ..)`).
///
/// Every card fills the row it sits in. Cards that each stopped at their own
/// content width made the Video page a stack of blocks starting over (0.6.0
/// field report), and inside `ui.columns` filling is what gives two
/// side-by-side cards the same width. egui's `Frame::show` sizes its box from
/// the content AFTER the fact and cannot claim the row first, so begin/end
/// are called by hand here: same frame, only the content UI is told its
/// minimum width while its cursor is still at the card's left edge (wider
/// content still grows the card - it is a minimum).
pub fn card_with<R>(
    ui: &mut egui::Ui,
    border: egui::Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let inner_width = (ui.available_width() - 22.0).max(0.0); // inner margin 2x10 + stroke 2x1
    let frame = egui::Frame::new()
        .fill(BG_RAISED)
        .stroke(egui::Stroke::new(1.0, border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10));
    let mut prepared = frame.begin(ui);
    prepared.content_ui.set_min_width(inner_width);
    let inner = add(&mut prepared.content_ui);
    let response = prepared.end(ui);
    egui::InnerResponse { inner, response }
}

/// The plain card: same surface as an inactive button, the palette's own line.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    card_with(ui, BORDER, add)
}

/// The deepest surface inside a page, like a text field: for content the
/// user reads (a log, a command line) rather than controls they press.
/// It fills the row like `card_with` (see its comment for the why): a text
/// the user reads spans the page, it does not hug its first line - the AV1
/// command-line preview used to size itself to its content instead.
pub fn text_surface<R>(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let inner_width = (ui.available_width() - 22.0).max(0.0); // inner margin 2x10 + stroke 2x1
    let frame = egui::Frame::new()
        .fill(BG_DEEPEST)
        .stroke(egui::Stroke::new(1.0, BORDER))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10));
    let mut prepared = frame.begin(ui);
    prepared.content_ui.set_min_width(inner_width);
    let inner = add(&mut prepared.content_ui);
    let response = prepared.end(ui);
    egui::InnerResponse { inner, response }
}

/// A text cell of a fixed width inside a row: pinned to the cell's left,
/// one row, elided with `…`, and the width is kept even when the text is
/// short - so the widgets that follow it stay in their column. The hover area
/// is the whole cell. (The text is not selectable: it is painted from a
/// `LayoutJob` rather than through `egui::Label`.)
///
/// egui's own paths could not do it: `Ui::add_sized` lays its child out with
/// `Layout::centered_and_justified` (`ui.rs`, 0.38, whose own TODO says so)
/// and centres the text; `Ui::put` and a scoped child ended up against
/// another edge. All three were measured on the Muxing page, where a list of
/// track names started at a different x on every row.
pub fn cell_label(
    ui: &mut egui::Ui,
    width: f32,
    text: impl Into<egui::RichText>,
) -> egui::Response {
    // The cell's rect is reserved by the parent, so whatever happens to the
    // text, the widgets after it keep their column. The text itself is laid
    // out and painted here: every container path tried first (`add_sized`,
    // `put`, a scoped child UI) aligned the glyphs to something else - the
    // centre, or the right edge - which is exactly what a list of names must
    // not do.
    let (rect, cell) = ui.allocate_exact_size(
        egui::vec2(width, ui.spacing().interact_size.y),
        egui::Sense::hover(),
    );
    let mut job = egui::text::LayoutJob::default();
    text.into().append_to(
        &mut job,
        ui.style(),
        egui::FontSelection::Default,
        egui::Align::Center,
    );
    // One row, elided with the overflow character when it does not fit.
    job.wrap = egui::text::TextWrapping {
        max_width: width,
        max_rows: 1,
        break_anywhere: true,
        ..Default::default()
    };
    job.halign = egui::Align::LEFT;
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let top = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(top, galley, ui.visuals().text_color());
    cell
}

/// The one filled action of a view: amber, dark semibold label.///
/// `enabled` is part of the API on purpose. egui does not dim a button whose
/// `fill` was set explicitly - the override is applied after the state style
/// (`button.rs`, read in 0.38) - so a disabled primary button would look
/// live. The disabled case therefore falls back to the plain look every
/// other disabled button of the app has.
pub fn primary_button(label: impl Into<egui::RichText>, enabled: bool) -> egui::Button<'static> {
    let label = strong(label);
    if enabled {
        egui::Button::new(label.color(ON_ACCENT))
            .fill(ACCENT)
            .stroke(egui::Stroke::new(1.0, ACCENT))
            .corner_radius(egui::CornerRadius::same(6))
    } else {
        egui::Button::new(label.color(TEXT_MUTED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_unparsable_font_is_refused_not_passed_on() {
        let dir = std::env::temp_dir().join(format!("essencoder-fonts-{}", std::process::id()));
        // Nothing on disk: `None`, never a panic (egui panics on a bad font).
        assert!(read_font(&dir, "not-there.ttf").is_none());
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("junk.ttf"), b"not a font at all").expect("write");
        assert!(read_font(&dir, "junk.ttf").is_none());
        // A real TrueType header is accepted (the machine's own Segoe UI).
        let fonts = fonts_dir();
        if fonts.join("segoeui.ttf").is_file() {
            assert!(read_font(&fonts, "segoeui.ttf").is_some());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The palette's promise, measured: the state colours are far enough apart
    /// where they appear together, and text stays readable on its surfaces.
    ///
    /// One measurement shaped the roles: the amber accent is only 49 (of 441)
    /// away from the warning orange. So the accent is **not** a state colour -
    /// it marks what the app itself highlights (a selection, a slider's filled
    /// part, the primary button) and never a message. Where an amber line
    /// announced an available update beside an orange "changed by hand", the
    /// Tools page now uses the plain text colour.
    #[test]
    fn state_colours_are_apart_and_text_stays_readable() {
        let dist = |a: egui::Color32, b: egui::Color32| {
            ((a.r() as i32 - b.r() as i32).pow(2)
                + (a.g() as i32 - b.g() as i32).pow(2)
                + (a.b() as i32 - b.b() as i32).pow(2))
            .isqrt()
        };
        // The three state colours.
        assert!(dist(OK, WARN) > 100, "{}", dist(OK, WARN));
        assert!(dist(WARN, DANGER) > 50, "{}", dist(WARN, DANGER));
        assert!(dist(OK, DANGER) > 120, "{}", dist(OK, DANGER));
        // The accent against the colours that share a screen with it (a red
        // row beside an amber selection, a green ok beside a filled slider).
        assert!(dist(ACCENT, DANGER) > 70, "{}", dist(ACCENT, DANGER));
        assert!(dist(ACCENT, OK) > 100, "{}", dist(ACCENT, OK));
        // And its closeness to the warning orange, kept visible as a fact: a
        // page that starts using `ACCENT` for a message breaks this test.
        assert!(dist(ACCENT, WARN) < 60, "{}", dist(ACCENT, WARN));
        // The one cool colour, against the warm ones it must never be
        // confused with. WARN is the important one: on the Video page a blue
        // "Dolby Vision" label sits right above an orange caution.
        for other in [WARN, DANGER, ACCENT] {
            assert!(dist(INFO, other) > 100, "{}", dist(INFO, other));
        }
        // Against the success green the bar is lower, and that is a fact of
        // the RGB scale rather than a hole: a light blue and a light green
        // differ almost only in their blue channel (measured 96 of 441), and
        // the two never caption lines of one screen - the green marks job and
        // tool status (Tools, Encode), the blue facts about the source (Video).
        assert!(dist(INFO, OK) > 85, "{}", dist(INFO, OK));
        // Progress lanes: each apart, and none of them the main bar's accent.
        assert!(dist(LANE_COOL, LANE_COOL_SWEEP) < 40);
        assert!(
            dist(LANE_COOL, LANE_WARM) > 70,
            "{}",
            dist(LANE_COOL, LANE_WARM)
        );
        // The grain lane is the warm one that runs UNDER the main bar most
        // of the time: it must not melt into the main bar's fill, the accent,
        // or a warning, and stay apart from the audio lane's green.
        assert!(
            dist(LANE_GRAIN, ACCENT) > 50,
            "{}",
            dist(LANE_GRAIN, ACCENT)
        );
        assert!(dist(LANE_GRAIN, WARN) > 75, "{}", dist(LANE_GRAIN, WARN));
        assert!(
            dist(LANE_GRAIN, DANGER) > 50,
            "{}",
            dist(LANE_GRAIN, DANGER)
        );
        assert!(
            dist(LANE_GRAIN, LANE_WARM) > 70,
            "{}",
            dist(LANE_GRAIN, LANE_WARM)
        );
        for lane in [LANE_COOL, LANE_COOL_SWEEP, LANE_WARM, LANE_GRAIN] {
            assert!(dist(lane, ACCENT_FILL) > 40, "{}", dist(lane, ACCENT_FILL));
        }
        // The selection stroke is the text colour of everything selected
        // (read in egui 0.38: `interact_selectable`, the ProgressBar label
        // fallback, selected text inside a TextEdit). A progress bar's label
        // rides on two backgrounds at once - the amber fill and the dark
        // rail - so it must read on BOTH: this is the measurement that keeps
        // the 0.5.0 amber-on-amber bug from coming back.
        let sel = visuals().selection.stroke.color;
        assert_eq!(visuals().selection.bg_fill, ACCENT_FILL);
        assert!(dist(sel, ACCENT_FILL) > 200, "{}", dist(sel, ACCENT_FILL));
        assert!(dist(sel, BG_DEEPEST) > 200, "{}", dist(sel, BG_DEEPEST));
        // Text on surfaces, including the two dimmer levels.
        for surface in [BG_DEEPEST, BG_PANEL, BG_RAISED] {
            assert!(dist(TEXT_STRONG, surface) > 150);
            assert!(dist(TEXT, surface) > 100);
            assert!(dist(TEXT_LOG, surface) > 70);
            assert!(dist(TEXT_MUTED, surface) > 150);
        }
        // The primary button: dark ink on amber.
        assert!(dist(ON_ACCENT, ACCENT) > 200);
    }
}
