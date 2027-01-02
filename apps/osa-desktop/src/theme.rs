//! How everything looks. It is dark, since consoles stand in dark rooms, and colours are
//! only used where they mean something.

use std::sync::Arc;

use egui::{
    Align2, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Margin, Pos2, Rect, Response, RichText, Sense, Shadow, Stroke, StrokeKind, TextStyle, Ui, Vec2,
    pos2, vec2,
};

pub const BACKGROUND: Color32 = Color32::from_rgb(0x15, 0x17, 0x1B);
pub const SIDE: Color32 = Color32::from_rgb(0x0F, 0x11, 0x14);
pub const CARD: Color32 = Color32::from_rgb(0x1C, 0x1F, 0x25);
pub const RAISED: Color32 = Color32::from_rgb(0x28, 0x2C, 0x34);
pub const HOVER: Color32 = Color32::from_rgb(0x32, 0x37, 0x41);
pub const LINE: Color32 = Color32::from_rgb(0x2B, 0x30, 0x39);
pub const TEXT: Color32 = Color32::from_rgb(0xE8, 0xEA, 0xED);
pub const SOFT: Color32 = Color32::from_rgb(0xA3, 0xAA, 0xB5);
pub const FAINT: Color32 = Color32::from_rgb(0x74, 0x7C, 0x89);
pub const ACCENT: Color32 = Color32::from_rgb(0x4C, 0x9A, 0xFF);
pub const ACCENT_DARK: Color32 = Color32::from_rgb(0x1F, 0x5F, 0xB8);
pub const GOOD: Color32 = Color32::from_rgb(0x3F, 0xC3, 0x80);
pub const WARN: Color32 = Color32::from_rgb(0xF2, 0xB1, 0x3C);
pub const BAD: Color32 = Color32::from_rgb(0xF0, 0x5D, 0x5E);

const STRONG: &str = "strong";

/// The thicker kind of letters.
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

pub fn normal(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn apply(ctx: &Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, normal(12.0)),
            (TextStyle::Body, normal(14.0)),
            (TextStyle::Button, normal(14.0)),
            (TextStyle::Heading, strong(20.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        let spacing = &mut style.spacing;
        spacing.item_spacing = vec2(8.0, 8.0);
        spacing.button_padding = vec2(12.0, 6.0);
        spacing.interact_size = vec2(36.0, 30.0);
        spacing.combo_width = 120.0;
        spacing.combo_height = 340.0;
        spacing.menu_margin = Margin::same(6);
        spacing.icon_width = 18.0;
        spacing.icon_width_inner = 10.0;
        spacing.icon_spacing = 8.0;
        spacing.tooltip_width = 360.0;
        spacing.scroll = egui::style::ScrollStyle::solid();
        spacing.scroll.bar_width = 9.0;
        spacing.scroll.bar_inner_margin = 3.0;
        style.interaction.selectable_labels = false;
        style.interaction.tooltip_delay = 0.35;
        style.animation_time = 0.08;
        let visuals = &mut style.visuals;
        visuals.panel_fill = BACKGROUND;
        visuals.window_fill = CARD;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.window_corner_radius = CornerRadius::same(10);
        visuals.menu_corner_radius = CornerRadius::same(8);
        visuals.window_shadow = Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(130),
        };
        visuals.popup_shadow = visuals.window_shadow;
        visuals.extreme_bg_color = SIDE;
        visuals.text_edit_bg_color = Some(SIDE);
        visuals.faint_bg_color = CARD;
        visuals.hyperlink_color = ACCENT;
        visuals.warn_fg_color = WARN;
        visuals.error_fg_color = BAD;
        visuals.weak_text_color = Some(SOFT);
        visuals.selection.bg_fill = ACCENT_DARK;
        visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        visuals.slider_trailing_fill = true;
        visuals.disabled_alpha = 0.45;
        let widgets = &mut visuals.widgets;
        for (state, fill, text, line) in [
            (&mut widgets.noninteractive, CARD, TEXT, LINE),
            (&mut widgets.inactive, RAISED, TEXT, LINE),
            (&mut widgets.hovered, HOVER, Color32::WHITE, FAINT),
            (&mut widgets.active, HOVER, Color32::WHITE, ACCENT),
            (&mut widgets.open, HOVER, Color32::WHITE, FAINT),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.fg_stroke = Stroke::new(1.0, text);
            state.bg_stroke = Stroke::new(1.0, line);
            state.corner_radius = CornerRadius::same(6);
            state.expansion = 0.0;
        }
    });
}

/// The letters that Windows itself uses, or those of egui on other systems.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let proportional = fonts.families[&FontFamily::Proportional].clone();
    let mut strong = proportional;
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe-strong", "seguisb.ttf")] {
        let windows = std::env::var_os("SystemRoot").unwrap_or_default();
        let path = std::path::Path::new(&windows).join("Fonts").join(file);
        let Ok(data) = std::fs::read(path) else {
            continue;
        };
        let data = Arc::new(FontData::from_owned(data));
        fonts.font_data.insert(name.to_owned(), data);
        if name == "segoe" {
            let family = fonts.families.get_mut(&FontFamily::Proportional);
            family
                .into_iter()
                .for_each(|f| f.insert(0, name.to_owned()));
        }
        strong.insert(0, name.to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name(STRONG.into()), strong);
    fonts
}

pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(strong(20.0)).color(TEXT));
}

/// The name of a card.
pub fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(strong(15.0)).color(TEXT));
}

/// An explanation, which wraps.
pub fn hint(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(SOFT)).wrap())
}

pub fn card() -> Frame {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(16))
}

/// Something that has to be answered before anything else.
pub fn modal(name: &str) -> egui::Modal {
    let frame = card().inner_margin(Margin::same(20)).shadow(Shadow {
        offset: [0, 8],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(130),
    });
    egui::Modal::new(egui::Id::unique(name)).frame(frame)
}

/// The button for what people most likely want to do. There is one at most in each part.
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE))
        .fill(ACCENT_DARK)
        .stroke(Stroke::new(1.0, ACCENT))
}

pub fn button(text: &str) -> egui::Button<'_> {
    egui::Button::new(text)
}

/// Says what a button is about, for programs and for people who cannot see where it is.
pub fn named(response: Response, text: impl Into<String>) -> Response {
    let (enabled, text) = (response.enabled(), text.into());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &text));
    response
}

/// For things that cannot be taken back.
pub fn danger(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(BAD)).stroke(Stroke::new(1.0, BAD))
}

/// A small round light.
pub fn dot(ui: &mut Ui, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
    response
}

/// A word in a coloured box.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), strong(11.5), color);
    let size = galley.size() + vec2(14.0, 6.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 9.0, color.gamma_multiply(0.16));
    painter.galley(rect.center() - galley.size() / 2.0, galley, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    response
}

pub fn level_color(db: f32) -> Color32 {
    match db {
        db if db > -1.0 => BAD,
        db if db > -9.0 => WARN,
        _ => GOOD,
    }
}

/// How much of a meter a level fills, where the quietest it shows is -60 dB.
pub fn level_part(db: Option<f32>) -> f32 {
    db.map_or(0.0, |db| ((db + 60.0) / 60.0).clamp(0.0, 1.0))
}

pub fn paint_meter(painter: &egui::Painter, rect: Rect, db: Option<f32>) {
    painter.rect_filled(rect, 1.5, SIDE);
    let part = level_part(db);
    if part <= 0.0 {
        return;
    }
    let mut bar = rect;
    if rect.width() >= rect.height() {
        bar.set_width(rect.width() * part);
    } else {
        bar.min.y = rect.bottom() - rect.height() * part;
    }
    painter.rect_filled(bar, 1.5, level_color(db.unwrap_or(-60.0)));
}

pub fn meter(ui: &mut Ui, size: Vec2, db: Option<f32>) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_meter(ui.painter(), rect, db);
    response
}

/// Such as `-18 dB`.
pub fn level_text(db: Option<f32>) -> String {
    db.map_or_else(|| "silent".into(), |db| format!("{db:.0} dB"))
}

/// A closed or open padlock.
pub fn paint_lock(painter: &egui::Painter, center: Pos2, closed: bool, color: Color32) {
    let body = Rect::from_center_size(center + vec2(0.0, 2.5), vec2(10.0, 7.5));
    painter.rect_filled(body, 1.5, color);
    let shift = if closed { 0.0 } else { 4.5 };
    let (left, right) = (center.x - 3.0 + shift, center.x + 3.0 + shift);
    let (top, bottom) = (center.y - 5.0, body.top());
    let stroke = Stroke::new(1.6, color);
    let arch = vec![
        pos2(left, bottom),
        pos2(left, top + 2.0),
        pos2(left + 1.0, top),
        pos2(right - 1.0, top),
        pos2(right, top + 2.0),
        pos2(right, if closed { bottom } else { top + 3.0 }),
    ];
    painter.line(arch, stroke);
}

/// A switch that is on or off, with what it is for next to it.
pub fn switch(ui: &mut Ui, on: bool, enabled: bool, text: &str) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), normal(14.0), TEXT);
    let size = vec2(34.0 + 10.0 + galley.size().x, 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let info = || egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, text);
    response.widget_info(info);
    let fade = if enabled { 1.0 } else { 0.45 };
    let track = Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(34.0, 18.0));
    let fill = match (on, response.hovered()) {
        (true, _) => ACCENT,
        (false, true) => HOVER,
        (false, false) => RAISED,
    };
    let painter = ui.painter();
    painter.rect(
        track,
        9.0,
        fill.gamma_multiply(fade),
        Stroke::new(1.0, if on { ACCENT } else { FAINT }.gamma_multiply(fade)),
        StrokeKind::Inside,
    );
    let knob = track.left() + if on { 25.0 } else { 9.0 };
    let knob_color = if on { Color32::WHITE } else { SOFT };
    painter.circle_filled(
        pos2(knob, track.center().y),
        6.0,
        knob_color.gamma_multiply(fade),
    );
    let at = pos2(
        track.right() + 10.0,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(at, galley, TEXT.gamma_multiply(fade));
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(3.0),
            6.0,
            Stroke::new(1.0, ACCENT),
            StrokeKind::Inside,
        );
    }
    response
}

/// Something to look at when a list is empty.
pub fn nothing(ui: &mut Ui, title: &str, text: &str) {
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).font(strong(16.0)).color(SOFT));
        ui.set_max_width(460.0);
        hint(ui, text);
    });
}

/// Text that gets dots at its end if it does not fit.
pub fn paint_text(painter: &egui::Painter, rect: Rect, text: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width().max(0.0));
    let galley = painter.layout_job(job);
    let at = Align2::LEFT_CENTER.align_size_within_rect(galley.size(), rect);
    painter.galley(at.min, galley, color);
}

/// The sign of OpenStage Audio: three bars, like levels on a stage.
pub fn paint_sign(painter: &egui::Painter, rect: Rect) {
    for (index, height) in [0.55, 1.0, 0.75].into_iter().enumerate() {
        let width = rect.width() * 0.22;
        let x = rect.left() + rect.width() * (0.11 + 0.28 * index as f32);
        let top = rect.bottom() - rect.height() * height;
        let bar = Rect::from_min_max(pos2(x, top), pos2(x + width, rect.bottom()));
        let color = if index == 1 { Color32::WHITE } else { ACCENT };
        painter.rect_filled(bar, width * 0.3, color);
    }
}

/// The same as a picture for the title bar and the taskbar.
pub fn icon() -> egui::IconData {
    const SIZE: usize = 64;
    let mut rgba = vec![0; SIZE * SIZE * 4];
    let mut fill = |x0: usize, x1: usize, y0: usize, y1: usize, color: Color32| {
        for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))) {
            let corner = (x == x0 || x + 1 == x1) && (y == y0 || y + 1 == y1);
            if !corner {
                rgba[(y * SIZE + x) * 4..][..4].copy_from_slice(&color.to_array());
            }
        }
    };
    fill(0, SIZE, 0, SIZE, SIDE);
    fill(12, 24, 28, 52, ACCENT);
    fill(26, 38, 12, 52, Color32::WHITE);
    fill(40, 52, 20, 52, ACCENT);
    egui::IconData {
        rgba,
        width: SIZE as u32,
        height: SIZE as u32,
    }
}
