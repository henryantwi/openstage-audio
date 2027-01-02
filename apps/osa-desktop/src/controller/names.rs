//! Gives channels names, such as Kick and Vocal.

use std::collections::BTreeMap;
use std::sync::Arc;

use egui::{RichText, ScrollArea, TextEdit, Ui, vec2};
use osa_desk::{Change, Id, Source};
use osa_protocol::MAX_LABEL_LEN;

use super::{Shared, header};
use crate::theme;

#[derive(Default)]
pub struct NamesPage {
    selected: Option<Id>,
    /// What people are typing, by channel.
    typed: BTreeMap<u16, String>,
    /// A whole list to enter at once.
    list: Option<String>,
}

/// As much of a name as fits.
fn fit(name: &str) -> String {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).collect();
    let end = name.floor_char_boundary(MAX_LABEL_LEN);
    name[..end].trim_end().to_owned()
}

fn rename(shared: &mut Shared, source: &Source, channel: u16, text: &str) {
    let name = fit(text);
    if name != source.channel_name(channel).unwrap_or_default() {
        shared.change(Change::Names {
            source: source.id,
            first: channel,
            names: vec![name],
        });
    }
}

impl NamesPage {
    /// Uses what was typed until now.
    pub fn leave(&mut self, shared: &mut Shared) {
        let view = Arc::clone(&shared.view);
        let source = self.selected.and_then(|id| view.source(id));
        for (channel, text) in std::mem::take(&mut self.typed) {
            if let Some(source) = source {
                rename(shared, source, channel, &text);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let view = Arc::clone(&shared.view);
        let sources: Vec<_> = view.sources.iter().filter(|source| source.online).collect();
        let can_type = self.selected.is_some();
        header(
            ui,
            "Channel names",
            "They are kept on the computer that sends the channels, so everybody sees the same.",
            |ui| {
                let list = egui::Button::new("Enter a list");
                let tip = "Type or paste all names at once, one per line";
                if ui.add_enabled(can_type, list).on_hover_text(tip).clicked() {
                    self.list = Some(String::new());
                }
            },
        );
        if sources.is_empty() {
            self.selected = None;
            theme::nothing(
                ui,
                "Nothing that sends audio is running",
                "Start the sender on the computer beside the console, and its channels show up \
                 here.",
            );
            return;
        }
        if !sources
            .iter()
            .any(|source| Some(source.id) == self.selected)
        {
            self.selected = Some(sources[0].id);
            self.typed.clear();
        }
        ui.horizontal(|ui| {
            for source in &sources {
                let is_it = Some(source.id) == self.selected;
                let button = egui::Button::selectable(is_it, source.name.as_str());
                if ui.add(button).clicked() && !is_it {
                    self.leave(shared);
                    self.selected = Some(source.id);
                }
            }
        });
        let Some(source) = self.selected.and_then(|id| view.source(id)) else {
            return;
        };
        let locked = shared.is_locked(source.id.device);
        if locked {
            theme::hint(
                ui,
                format!("{} is locked. Unlock it to change names.", source.computer),
            );
        } else if !source.can_be_named {
            theme::hint(
                ui,
                "That computer runs an older version, whose channels cannot have names. Run \
                 the newest installer there.",
            );
        }
        if source.channels == 0 {
            theme::nothing(
                ui,
                "Its audio device does not run",
                "Its channels show up as soon as it does.",
            );
            return;
        }
        ui.add_space(4.0);
        let enabled = source.can_be_named && !locked;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.fields(ui, shared, source, enabled);
        });
        self.list_window(ui, shared, source);
    }

    fn fields(&mut self, ui: &mut Ui, shared: &mut Shared, source: &Source, enabled: bool) {
        const WIDTH: f32 = 290.0;
        const MOST_ROWS: u16 = 16;
        let columns = ((ui.available_width() / WIDTH) as u16).max(1);
        let rows = source.channels.div_ceil(columns).max(MOST_ROWS);
        ui.horizontal_top(|ui| {
            for first in (0..source.channels).step_by(rows.into()) {
                ui.vertical(|ui| {
                    ui.set_width(WIDTH - 20.0);
                    for channel in first..(first + rows).min(source.channels) {
                        self.field(ui, shared, source, channel, enabled);
                    }
                });
                ui.add_space(12.0);
            }
        });
    }

    fn field(
        &mut self,
        ui: &mut Ui,
        shared: &mut Shared,
        source: &Source,
        channel: u16,
        enabled: bool,
    ) {
        let now = source.channel_name(channel).unwrap_or_default();
        ui.horizontal(|ui| {
            let number = RichText::new((channel + 1).to_string()).font(theme::strong(13.0));
            let number = number.color(theme::SOFT);
            ui.add_sized(
                [26.0, 26.0],
                egui::Label::new(number).halign(egui::Align::Max),
            );
            let level = source
                .levels_db
                .get(usize::from(channel))
                .copied()
                .flatten();
            theme::meter(ui, vec2(5.0, 22.0), level).on_hover_text(theme::level_text(level));
            let mut text = self
                .typed
                .get(&channel)
                .map_or(now, String::as_str)
                .to_owned();
            let edit = TextEdit::singleline(&mut text)
                .id_salt(("name", source.id, channel))
                .hint_text(RichText::new(format!("Channel {}", channel + 1)).color(theme::FAINT))
                .desired_width(190.0);
            let response = ui.add_enabled(enabled, edit);
            if response.changed() {
                self.typed.insert(channel, text);
            }
            if response.lost_focus()
                && let Some(text) = self.typed.remove(&channel)
                && !ui.input(|input| input.key_pressed(egui::Key::Escape))
            {
                rename(shared, source, channel, &text);
            }
        });
    }

    fn list_window(&mut self, ui: &Ui, shared: &mut Shared, source: &Source) {
        let Some(list) = &mut self.list else { return };
        let (mut save, mut cancel) = (false, false);
        let modal = theme::modal("names list").show(ui.ctx(), |ui| {
            ui.set_width(380.0);
            theme::heading(ui, &format!("Names for {}", source.name));
            theme::hint(
                ui,
                "One per line: the first line is channel 1. An empty line leaves a channel \
                 without a name.",
            );
            ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                let edit = TextEdit::multiline(list)
                    .hint_text("Kick\nSnare\nHi-hat")
                    .desired_rows(14)
                    .desired_width(f32::INFINITY);
                ui.add(edit);
            });
            ui.horizontal(|ui| {
                let some = !list.trim().is_empty();
                save = ui
                    .add_enabled(some, theme::primary("Use these names"))
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if save {
            let lines = list.trim_end().lines().map(fit);
            let names = lines.take(source.channels.into()).collect();
            let changes = Change::names(source.id, 0, names);
            let quiet = changes.len() - 1;
            for (index, change) in changes.into_iter().enumerate() {
                let ticket = shared.change(change);
                if index < quiet {
                    shared.quiet.push(ticket);
                }
            }
        }
        if save || cancel || modal.should_close() {
            self.list = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_cut_where_a_letter_ends() {
        assert_eq!(fit("  Kick\t"), "Kick");
        let long = "\u{fc}".repeat(20);
        assert_eq!(fit(&long), "\u{fc}".repeat(MAX_LABEL_LEN / 2));
    }
}
