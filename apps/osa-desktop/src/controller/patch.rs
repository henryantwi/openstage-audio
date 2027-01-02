//! Chooses what each destination plays, down to single channels.

use std::sync::Arc;

use egui::{
    Color32, CursorIcon, FontId, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use osa_control::MAX_PATCH;
use osa_desk::{Change, Destination, Id, Source, View};
use osa_live::report::span;
use serde_json::{Value, json};

use super::{Shared, channel_text, delay_slider};
use crate::theme;

/// The sides of a field in the grid.
const CELL: f32 = 24.0;
const ROW_HEADER: f32 = 200.0;
const COLUMN_HEADER: f32 = 116.0;
/// As many as a patch can choose from.
const MOST_CHANNELS: u16 = MAX_PATCH as u16;

/// A field of the grid: the destination's channel, and the source's.
type Cell = (u16, u16);

#[derive(Clone, Copy)]
struct Drag {
    from: Cell,
    to: Cell,
    /// Whether it takes connections away.
    clears: bool,
}

#[derive(Default)]
pub struct PatchPage {
    selected: Option<Id>,
    as_list: bool,
    drag: Option<Drag>,
    /// The waiting time while somebody moves its slider.
    delay: Option<(Id, u16)>,
    hovered: Option<Cell>,
    /// Where the grid is on the screen, for programs that want to click on it.
    grid: Option<Rect>,
    offset: egui::Vec2,
}

fn color_of(destination: &Destination) -> Color32 {
    match destination.status {
        "playing" => theme::GOOD,
        "not-connected" | "closed" | "offline" | "manual" => theme::FAINT,
        "no-audio" | "refused" | "unreadable" => theme::BAD,
        _ => theme::WARN,
    }
}

impl PatchPage {
    pub fn state(&self) -> Value {
        json!({
            "selected": self.selected,
            "shown_as": if self.as_list { "list" } else { "grid" },
            "grid": self.grid.map(|grid| json!({
                "left": grid.left(), "top": grid.top(), "cell": CELL,
                "right": grid.right(), "bottom": grid.bottom(),
                "scrolled_x": self.offset.x, "scrolled_y": self.offset.y,
            })),
        })
    }

    /// Forgets what is half done.
    pub fn leave(&mut self) {
        (self.drag, self.delay) = (None, None);
    }

    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let view = Arc::clone(&shared.view);
        if view.destinations.is_empty() {
            theme::title(ui, "Patch");
            theme::nothing(
                ui,
                "Nothing that plays was found yet",
                "A computer shows up here as soon as its OSA program runs: a DAW that uses the \
                 OpenStage Audio device, or the mix player. Start one on the page \
                 \"This computer\", or on another computer.",
            );
            return;
        }
        let exists = |id: &Id| view.destination(*id).is_some();
        if !self.selected.as_ref().is_some_and(exists) {
            self.drag = None;
            // Preferably the DAW, as that is where the patching happens.
            let inputs = view
                .destinations
                .iter()
                .find(|d| d.id.number == 0 && d.online);
            self.selected = inputs.or(view.destinations.first()).map(|d| d.id);
        }
        let mut clicked = None;
        egui::Panel::left("destinations")
            .exact_size(236.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new())
            .show(ui, |ui| {
                theme::title(ui, "Patch");
                theme::hint(ui, "Who plays");
                ui.add_space(4.0);
                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for destination in &view.destinations {
                        if self.destination_card(ui, shared, destination) {
                            clicked = Some(destination.id);
                        }
                    }
                });
            });
        let Some(destination) = self.selected.and_then(|id| view.destination(id)) else {
            return;
        };
        let margin = egui::Margin {
            left: 20,
            ..Default::default()
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(margin))
            .show(ui, |ui| self.details(ui, shared, &view, destination));
        // Only now, so that what was typed for the old one still gets there.
        if let Some(id) = clicked.filter(|&id| Some(id) != self.selected) {
            (self.selected, self.drag) = (Some(id), None);
            ui.ctx().request_repaint();
        }
    }

    /// Returns whether it was clicked.
    fn destination_card(&self, ui: &mut Ui, shared: &Shared, destination: &Destination) -> bool {
        let selected = self.selected == Some(destination.id);
        let size = vec2(ui.available_width() - 4.0, 58.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let name = &destination.name;
        let info = || egui::WidgetInfo::selected(egui::Role::Button, true, selected, name);
        response.widget_info(info);
        let painter = ui.painter();
        let fill = match (selected, response.hovered()) {
            (true, _) => theme::RAISED,
            (false, true) => theme::HOVER,
            (false, false) => theme::CARD,
        };
        let line = if selected { theme::ACCENT } else { theme::LINE };
        painter.rect(rect, 8.0, fill, Stroke::new(1.0, line), StrokeKind::Inside);
        let dot = pos2(rect.left() + 16.0, rect.top() + 20.0);
        painter.circle_filled(dot, 4.0, color_of(destination));
        let locked = if destination.locked { 24.0 } else { 0.0 };
        let text = Rect::from_min_max(
            pos2(rect.left() + 28.0, rect.top() + 9.0),
            pos2(rect.right() - 10.0 - locked, rect.top() + 30.0),
        );
        theme::paint_text(painter, text, name, theme::strong(14.0), theme::TEXT);
        if destination.locked {
            let at = pos2(rect.right() - 18.0, rect.top() + 20.0);
            theme::paint_lock(painter, at, true, theme::WARN);
        }
        let (source, _) = shared.connection(destination);
        let below = match (destination.status, source) {
            ("offline", _) => "not running".to_owned(),
            (_, None) => "not connected".to_owned(),
            (_, Some(source)) => {
                let known = shared
                    .view
                    .source(source)
                    .map(|source| source.name.as_str());
                let name = known.or(destination.source_name.as_deref()).unwrap_or("?");
                if destination.closed {
                    format!("closed, set to {name}")
                } else {
                    name.to_owned()
                }
            }
        };
        let text = Rect::from_min_max(
            pos2(rect.left() + 28.0, rect.top() + 30.0),
            pos2(rect.right() - 10.0, rect.top() + 50.0),
        );
        theme::paint_text(painter, text, &below, theme::normal(12.5), theme::SOFT);
        response.on_hover_text(&destination.text).clicked()
    }

    fn details(&mut self, ui: &mut Ui, shared: &mut Shared, view: &View, to: &Destination) {
        let (source_id, patch) = shared.connection(to);
        let source = source_id.and_then(|id| view.source(id));
        let can_change = (to.online || to.closed) && !to.locked && to.status != "manual";

        ui.horizontal(|ui| {
            ui.label(RichText::new(&to.name).font(theme::strong(18.0)));
            ui.add_space(4.0);
            ui.label(RichText::new("plays").color(theme::SOFT));
            self.source_menu(ui, shared, view, to, source_id, can_change);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (as_list, text) in [(true, "List"), (false, "Grid")] {
                    let button = egui::Button::selectable(self.as_list == as_list, text);
                    if ui.add(button).clicked() {
                        self.as_list = as_list;
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            theme::dot(ui, color_of(to));
            let mut text = to.text.clone();
            if let Some(first) = text.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            ui.add(egui::Label::new(RichText::new(text).color(theme::SOFT)).truncate());
        });
        self.delay_row(ui, shared, to);

        if to.locked {
            lock_banner(ui, shared, to);
        } else if to.status == "manual" {
            theme::hint(
                ui,
                "An address in that computer's settings decides what it plays. Remove it in \
                 OSA Virtual Soundcard to choose here.",
            );
        } else if !to.can_be_patched && (to.online || to.closed) {
            theme::hint(
                ui,
                "This computer runs an older version, so only whole connections can be \
                 changed. Run the newest installer there to patch single channels.",
            );
        }
        if source_id.is_none() {
            (self.grid, self.drag) = (None, None);
            theme::nothing(
                ui,
                "Nothing is connected yet",
                "Choose above what it should play. It remembers that, and connects by itself \
                 from then on.",
            );
            return;
        }
        ui.add_space(2.0);
        let can_patch = can_change && to.can_be_patched;
        if !can_patch || self.as_list {
            self.drag = None;
        }
        ui.horizontal(|ui| {
            ui.add_enabled_ui(can_patch, |ui| {
                let tip = "Input 1 plays channel 1, input 2 plays channel 2, and so on";
                if ui.button("Straight").on_hover_text(tip).clicked() {
                    let straight = (0..to.channels).map(Some).collect();
                    shared.connect(to, source_id, straight);
                }
                if ui
                    .button("All off")
                    .on_hover_text("Every input is silent")
                    .clicked()
                {
                    shared.connect(to, source_id, vec![None; to.channels.into()]);
                }
            });
            let text = match self.hovered.filter(|_| !self.as_list) {
                Some((input, channel)) => {
                    let (now, other) = describe(source, &patch, input, channel);
                    if can_patch { now + &other } else { now }
                }
                None if can_patch && !self.as_list => {
                    "Click to connect or disconnect. Drag to patch several at once.".into()
                }
                None => String::new(),
            };
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(text).color(theme::SOFT)).truncate());
        });
        let highest = patch
            .iter()
            .flatten()
            .max()
            .map_or(0, |&highest| highest + 1);
        let channels = match source {
            Some(source) if source.channels > 0 => source.channels,
            _ => highest,
        };
        let channels = channels.clamp(1, MOST_CHANNELS);
        let sheet = Sheet {
            to,
            source,
            patch: &patch,
            channels,
            can_patch,
        };
        let new_patch = if self.as_list {
            self.grid = None;
            list(ui, &sheet)
        } else {
            self.grid(ui, &sheet)
        };
        if let Some(patch) = new_patch {
            shared.connect(to, source_id, patch);
        }
    }

    fn source_menu(
        &self,
        ui: &mut Ui,
        shared: &mut Shared,
        view: &View,
        to: &Destination,
        now: Option<Id>,
        can_change: bool,
    ) {
        let name = match now {
            None => "nothing".to_owned(),
            Some(id) => match view.source(id) {
                Some(source) => source.name.clone(),
                None => to.source_name.clone().unwrap_or_else(|| "?".into()),
            },
        };
        let mut wanted = now;
        ui.add_enabled_ui(can_change, |ui| {
            egui::ComboBox::from_id_salt(("source", to.id))
                .width(220.0)
                .selected_text(name)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut wanted, None, "nothing");
                    for source in &view.sources {
                        // The DAW's mix in its own inputs would howl.
                        let howls = source.id.device == to.id.device
                            && (source.id.number, to.id.number) == (1, 0);
                        let mut text = source.name.clone();
                        if !source.online {
                            text += "  (not running)";
                        }
                        ui.add_enabled_ui(!howls, |ui| {
                            ui.selectable_value(&mut wanted, Some(source.id), text);
                        });
                    }
                });
        });
        if wanted != now {
            shared.connect(to, wanted, (0..to.channels).map(Some).collect());
        }
    }

    fn delay_row(&mut self, ui: &mut Ui, shared: &mut Shared, to: &Destination) {
        let Some(now) = to.delay_ms else { return };
        let can_change = to.online && to.delay_can_be_changed && !to.locked;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Waiting time").color(theme::SOFT));
            let moved = self.delay.filter(|(id, _)| *id == to.id);
            let mut moved = moved.map(|(_, value)| value);
            // What is typed for one destination must never end up at another one.
            let slider = ui.push_id(to.id, |ui| {
                delay_slider(ui, &mut moved, now, to.least_delay_ms, can_change)
            });
            let chosen = slider.inner;
            self.delay = moved.map(|value| (to.id, value));
            if let Some(delay_ms) = chosen {
                let change = |delay_ms| Change::Delay {
                    destination: to.id,
                    delay_ms,
                };
                let ticket = shared.change(change(delay_ms));
                shared.can_undo(ticket, change(now));
            }
            if !to.is_playing() {
                return;
            }
            ui.add_space(12.0);
            let (text, color) = match to.silent_ms_lately {
                0 => (
                    "No audio missing in the last minute".to_owned(),
                    theme::GOOD,
                ),
                ms => (
                    format!("{} of audio missing in the last minute", span(ms)),
                    theme::WARN,
                ),
            };
            ui.label(RichText::new(text).color(color))
                .on_hover_text(format!(
                    "Since the device was opened: {} ms of silence in {} s.\n{} packets late, {} \
                 missing, {} repaired.\nThe longest pause of the network lately: {} ms.",
                    to.silent_ms,
                    to.played_seconds,
                    to.packets_late,
                    to.packets_missing,
                    to.packets_recovered,
                    to.longest_pause_ms
                ));
        });
    }

    /// Returns the new patch, if somebody changed it.
    fn grid(&mut self, ui: &mut Ui, sheet: &Sheet) -> Option<Vec<Option<u16>>> {
        let Sheet { to, channels, .. } = *sheet;
        let all = ui.available_rect_before_wrap();
        ui.allocate_rect(all, Sense::hover());
        let corner = all.min + vec2(ROW_HEADER, COLUMN_HEADER);
        let content = vec2(f32::from(channels), f32::from(to.channels)) * CELL;
        let bar = 14.0;
        let room = (all.max - corner).max(vec2(CELL, CELL));
        // The bars only need room if there is something to scroll.
        let body = Rect::from_min_size(corner, room.min(content + vec2(bar, bar)));
        self.grid = Some(body);

        let mut child = ui.new_child(UiBuilder::new().max_rect(body));
        let mut changed = None;
        let output = ScrollArea::both()
            .id_salt(("grid", to.id))
            .auto_shrink(false)
            .show(&mut child, |ui| {
                let (rect, response) = ui.allocate_exact_size(content, Sense::click_and_drag());
                let cell_at = |pos: Pos2, strict: bool| -> Option<Cell> {
                    let at = (pos - rect.min) / CELL;
                    let inside = rect.contains(pos);
                    let limit = |value: f32, count: u16| (value.max(0.0) as u16).min(count - 1);
                    let cell = (limit(at.y, to.channels), limit(at.x, channels));
                    (inside || !strict).then_some(cell)
                };
                self.hovered = response.hover_pos().and_then(|pos| cell_at(pos, true));
                if sheet.can_patch {
                    changed = self.drag(ui, sheet, &response, &cell_at);
                    response.on_hover_cursor(CursorIcon::PointingHand);
                }
                self.paint_cells(ui, sheet, rect);
            });
        self.offset = output.state.unclamped_offset();
        self.paint_row_headers(ui, sheet, all, body);
        self.paint_column_headers(ui, sheet, all, body);
        changed
    }

    fn drag(
        &mut self,
        ui: &Ui,
        sheet: &Sheet,
        response: &egui::Response,
        cell_at: &dyn Fn(Pos2, bool) -> Option<Cell>,
    ) -> Option<Vec<Option<u16>>> {
        let pointer = response.interact_pointer_pos();
        if let Some(pos) = pointer
            && let Some(to) = cell_at(pos, false)
        {
            match &mut self.drag {
                Some(drag) => drag.to = to,
                // A quick click is over before anybody has seen it.
                None if response.is_pointer_button_down_on() || response.clicked() => {
                    let origin = ui
                        .input(|input| input.pointer.press_origin())
                        .unwrap_or(pos);
                    let from = cell_at(origin, false)?;
                    let clears = sheet.patch[usize::from(from.0)] == Some(from.1);
                    self.drag = Some(Drag { from, to, clears });
                }
                None => {}
            }
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.drag = None;
        }
        if response.is_pointer_button_down_on() {
            return None;
        }
        let drag = self.drag.take()?;
        // Unless it ended in another way, such as with a question in front of it.
        if !ui.input(|input| input.pointer.primary_released()) {
            return None;
        }
        Some(apply(sheet.patch, drag, sheet.channels))
    }

    fn paint_cells(&self, ui: &Ui, sheet: &Sheet, rect: Rect) {
        let painter = ui.painter();
        let seen = ui.clip_rect();
        let preview = self
            .drag
            .map(|drag| apply(sheet.patch, drag, sheet.channels));
        let index = |from: f32, to: f32, count: u16| {
            let first = (from / CELL).floor().max(0.0) as u16;
            first..((to / CELL).ceil().max(0.0) as u16).min(count)
        };
        let rows = index(
            seen.top() - rect.top(),
            seen.bottom() - rect.top(),
            sheet.to.channels,
        );
        let columns = index(
            seen.left() - rect.left(),
            seen.right() - rect.left(),
            sheet.channels,
        );
        for row in rows {
            for column in columns.clone() {
                let min = rect.min + vec2(f32::from(column), f32::from(row)) * CELL;
                let cell = Rect::from_min_size(min, vec2(CELL, CELL)).shrink(1.0);
                let on = |patch: &[Option<u16>]| patch[usize::from(row)] == Some(column);
                let now = on(sheet.patch);
                let soon = preview.as_deref().map_or(now, on);
                let crossed = self
                    .hovered
                    .is_some_and(|hovered| hovered.0 == row || hovered.1 == column);
                let eighth = (row / 8 + column / 8) % 2 == 0;
                let empty = match (crossed, eighth) {
                    (true, _) => theme::HOVER,
                    (false, true) => theme::CARD,
                    (false, false) => Color32::from_rgb(0x19, 0x1C, 0x21),
                };
                painter.rect_filled(cell, 3.0, empty);
                let strength = match (now, soon) {
                    (true, true) => 1.0,
                    (false, true) => 0.6,
                    (true, false) => 0.25,
                    (false, false) => continue,
                };
                let usable = if sheet.can_patch {
                    theme::ACCENT
                } else {
                    theme::FAINT
                };
                painter.rect_filled(cell.shrink(2.0), 3.0, usable.gamma_multiply(strength));
            }
        }
        if let Some((row, column)) = self.hovered.filter(|_| sheet.can_patch) {
            let min = rect.min + vec2(f32::from(column), f32::from(row)) * CELL;
            let cell = Rect::from_min_size(min, vec2(CELL, CELL)).shrink(1.0);
            painter.rect_stroke(cell, 3.0, Stroke::new(1.0, theme::SOFT), StrokeKind::Inside);
        }
    }

    fn paint_row_headers(&self, ui: &Ui, sheet: &Sheet, all: Rect, body: Rect) {
        let place = Rect::from_min_max(
            pos2(all.left(), body.top()),
            pos2(body.left(), body.bottom()),
        );
        let painter = ui.painter_at(place);
        for row in 0..sheet.to.channels {
            let top = body.top() + f32::from(row) * CELL - self.offset.y;
            let rect = Rect::from_min_size(pos2(all.left(), top), vec2(ROW_HEADER - 6.0, CELL));
            if !rect.intersects(place) {
                continue;
            }
            let hovered = self.hovered.is_some_and(|hovered| hovered.0 == row);
            if hovered {
                painter.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 3.0, theme::CARD);
            }
            let plays = sheet.plays(row);
            let color = if plays.is_some() {
                theme::TEXT
            } else {
                theme::FAINT
            };
            let number = (row + 1).to_string();
            let right = pos2(rect.left() + 28.0, rect.center().y);
            let align = egui::Align2::RIGHT_CENTER;
            painter.text(right, align, number, theme::strong(12.5), color);
            let text = match plays {
                None => "off".to_owned(),
                Some(channel) => sheet.name_of(channel),
            };
            let inside = Rect::from_min_max(
                pos2(rect.left() + 38.0, rect.top()),
                pos2(rect.right() - 54.0, rect.bottom()),
            );
            let soft = if plays.is_some() {
                theme::SOFT
            } else {
                theme::FAINT
            };
            theme::paint_text(&painter, inside, &text, theme::normal(12.5), soft);
            let meter =
                Rect::from_center_size(pos2(rect.right() - 24.0, rect.center().y), vec2(44.0, 5.0));
            theme::paint_meter(&painter, meter, sheet.input_level(row));
        }
        // The corner says what rows and columns are.
        let corner = ui.painter();
        let small = theme::normal(12.0);
        let at = pos2(all.left() + 2.0, body.top() - 8.0);
        corner.text(
            at,
            egui::Align2::LEFT_BOTTOM,
            "Inputs \u{2193}",
            small.clone(),
            theme::FAINT,
        );
        let at = pos2(body.left() - 10.0, body.top() - 8.0);
        corner.text(
            at,
            egui::Align2::RIGHT_BOTTOM,
            "Channels \u{2192}",
            small,
            theme::FAINT,
        );
    }

    fn paint_column_headers(&self, ui: &Ui, sheet: &Sheet, all: Rect, body: Rect) {
        let place =
            Rect::from_min_max(pos2(body.left(), all.top()), pos2(body.right(), body.top()));
        let painter = ui.painter_at(place);
        let used: std::collections::HashSet<u16> = sheet.patch.iter().flatten().copied().collect();
        for column in 0..sheet.channels {
            let left = body.left() + f32::from(column) * CELL - self.offset.x;
            let rect = Rect::from_min_max(pos2(left, all.top()), pos2(left + CELL, body.top()));
            if !rect.intersects(place) {
                continue;
            }
            if self.hovered.is_some_and(|hovered| hovered.1 == column) {
                painter.rect_filled(rect.shrink2(vec2(1.0, 0.0)), 3.0, theme::CARD);
            }
            let color = if used.contains(&column) {
                theme::TEXT
            } else {
                theme::SOFT
            };
            let center = pos2(rect.center().x, rect.bottom() - 18.0);
            let align = egui::Align2::CENTER_CENTER;
            painter.text(center, align, column + 1, theme::strong(12.0), color);
            let meter =
                Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 6.0), vec2(16.0, 4.0));
            theme::paint_meter(&painter, meter, sheet.channel_level(column));
            if let Some(name) = sheet.source.and_then(|source| source.channel_name(column)) {
                let room = COLUMN_HEADER - 34.0;
                paint_upright(
                    &painter,
                    pos2(rect.center().x, rect.bottom() - 30.0),
                    room,
                    name,
                    color,
                );
            }
        }
    }
}

/// Text that goes up from a place, for narrow columns.
fn paint_upright(painter: &egui::Painter, bottom: Pos2, room: f32, text: &str, color: Color32) {
    let font: FontId = theme::normal(12.5);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = painter.layout_job(job);
    let at = pos2(bottom.x - galley.size().y / 2.0, bottom.y);
    let angle = -std::f32::consts::FRAC_PI_2;
    painter.add(egui::epaint::TextShape::new(at, galley, color).with_angle(angle));
}

/// What a grid or a list shows.
struct Sheet<'a> {
    to: &'a Destination,
    source: Option<&'a Source>,
    patch: &'a [Option<u16>],
    /// How many the source has.
    channels: u16,
    can_patch: bool,
}

impl Sheet<'_> {
    /// The channel that an input plays, if the source has it.
    fn plays(&self, input: u16) -> Option<u16> {
        self.patch[usize::from(input)].filter(|&channel| channel < self.channels)
    }

    fn name_of(&self, channel: u16) -> String {
        let name = self.source.and_then(|source| source.channel_name(channel));
        name.map_or_else(|| format!("Channel {}", channel + 1), str::to_owned)
    }

    fn input_level(&self, input: u16) -> Option<f32> {
        *self.to.levels_db.get(usize::from(input))?
    }

    fn channel_level(&self, channel: u16) -> Option<f32> {
        *self.source?.levels_db.get(usize::from(channel))?
    }
}

/// The patch after a click, or after dragging: each input on the way gets the next
/// channel. Dragging sideways only moves the last one.
fn apply(patch: &[Option<u16>], drag: Drag, channels: u16) -> Vec<Option<u16>> {
    let mut patch = patch.to_vec();
    let ((row, column), (last, aim)) = (drag.from, drag.to);
    let (rows, down) = if last >= row {
        ((row..=last).collect::<Vec<_>>(), true)
    } else {
        ((last..=row).rev().collect(), false)
    };
    let single = rows.len() == 1;
    for (step, input) in rows.into_iter().enumerate() {
        let step = step as u16;
        let channel = match (single, down) {
            (true, _) => Some(aim),
            (false, true) => column.checked_add(step),
            (false, false) => column.checked_sub(step),
        };
        let Some(slot) = patch.get_mut(usize::from(input)) else {
            continue;
        };
        if drag.clears {
            if single && aim != column {
                *slot = Some(aim); // it was moved to another channel
            } else {
                *slot = None;
            }
        } else if let Some(channel) = channel.filter(|&channel| channel < channels) {
            *slot = Some(channel);
        }
    }
    patch
}

/// What a place in the grid means now, and what a click on it does.
fn describe(
    source: Option<&Source>,
    patch: &[Option<u16>],
    input: u16,
    channel: u16,
) -> (String, String) {
    let name = source.and_then(|source| source.channel_name(channel));
    let name = name.map(|name| format!(" ({name})")).unwrap_or_default();
    let (input_number, channel_number) = (input + 1, channel + 1);
    if patch.get(usize::from(input)) == Some(&Some(channel)) {
        let now = format!("Input {input_number} plays channel {channel_number}{name}.");
        (now, " Click to turn it off.".into())
    } else {
        let now = format!("Input {input_number}, channel {channel_number}{name}.");
        (now, " Click to connect them.".into())
    }
}

/// Every input with what it plays, for those who prefer words.
fn list(ui: &mut Ui, sheet: &Sheet) -> Option<Vec<Option<u16>>> {
    let mut changed = None;
    let rows = usize::from(sheet.to.channels);
    ScrollArea::vertical()
        .id_salt(("list", sheet.to.id))
        .auto_shrink(false)
        .show_rows(ui, 34.0, rows, |ui, range| {
            for input in range {
                let input = input as u16;
                ui.horizontal(|ui| {
                    ui.set_height(34.0);
                    let number = RichText::new(format!("Input {}", input + 1));
                    ui.add_sized(
                        [76.0, 28.0],
                        egui::Label::new(number).halign(egui::Align::Min),
                    );
                    theme::meter(ui, vec2(90.0, 6.0), sheet.input_level(input));
                    ui.add_space(8.0);
                    let now = sheet.plays(input);
                    let mut wanted = now;
                    let text = match now {
                        Some(channel) => channel_text(sheet.source, channel),
                        None => "off".into(),
                    };
                    ui.add_enabled_ui(sheet.can_patch, |ui| {
                        egui::ComboBox::from_id_salt(("input", sheet.to.id, input))
                            .width(260.0)
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut wanted, None, "off");
                                for channel in 0..sheet.channels {
                                    let text = channel_text(sheet.source, channel);
                                    ui.selectable_value(&mut wanted, Some(channel), text);
                                }
                            });
                    });
                    if wanted != now {
                        let mut patch = sheet.patch.to_vec();
                        patch[usize::from(input)] = wanted;
                        changed = Some(patch);
                    }
                });
            }
        });
    changed
}

fn lock_banner(ui: &mut Ui, shared: &mut Shared, to: &Destination) {
    let frame = theme::card()
        .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.5)))
        .inner_margin(egui::Margin::symmetric(12, 8));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(18.0, 22.0), Sense::hover());
            theme::paint_lock(ui.painter(), rect.center(), true, theme::WARN);
            ui.label(format!(
                "{} is locked, so nothing can be changed by accident.",
                to.computer
            ));
            if (to.online || shared.is_this(to.id.device)) && ui.button("Unlock").clicked() {
                shared.change(Change::Lock {
                    device: to.id.device,
                    locked: false,
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drag(from: Cell, to: Cell, clears: bool) -> Vec<Option<u16>> {
        let patch = [Some(0), Some(1), None, Some(3)];
        apply(&patch, Drag { from, to, clears }, 6)
    }

    #[test]
    fn a_click_connects_or_disconnects() {
        assert_eq!(
            drag((2, 5), (2, 5), false),
            [Some(0), Some(1), Some(5), Some(3)]
        );
        assert_eq!(drag((1, 1), (1, 1), true), [Some(0), None, None, Some(3)]);
        assert_eq!(
            drag((1, 1), (1, 4), true),
            [Some(0), Some(4), None, Some(3)]
        );
    }

    #[test]
    fn dragging_patches_several_in_a_row() {
        assert_eq!(
            drag((0, 2), (2, 2), false),
            [Some(2), Some(3), Some(4), Some(3)]
        );
        // Further than the source has channels.
        assert_eq!(
            drag((0, 4), (3, 9), false),
            [Some(4), Some(5), None, Some(3)]
        );
        assert_eq!(
            drag((2, 4), (0, 0), false),
            [Some(2), Some(3), Some(4), Some(3)]
        );
        assert_eq!(drag((0, 0), (1, 1), true), [None, None, None, Some(3)]);
    }
}
