//! Everybody who belongs to the system, and others who could.

use std::sync::Arc;

use egui::{RichText, ScrollArea, TextEdit, Ui};
use osa_desk::{Change, Computer, View};

use super::{Shared, header};
use crate::theme;

#[derive(Default)]
pub struct ComputersPage {
    /// Which computer gets another name, and what people typed so far.
    renaming: Option<(u64, String)>,
}

impl ComputersPage {
    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let view = Arc::clone(&shared.view);
        header(
            ui,
            "Computers",
            "Everyone with the same system code. Locking a computer keeps people from changing \
             it by accident.",
            |_| {},
        );
        if view.computers.is_empty() {
            theme::nothing(
                ui,
                "Nobody is here yet",
                "A computer shows up while one of its OSA programs runs.",
            );
        }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for computer in &view.computers {
                self.card(ui, shared, &view, computer);
            }
            if view.strangers.is_empty() {
                return;
            }
            ui.add_space(10.0);
            theme::heading(ui, "Not part of this system");
            for stranger in &view.strangers {
                theme::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        theme::dot(ui, theme::FAINT);
                        ui.label(RichText::new(&stranger.name).font(theme::strong(14.0)));
                        ui.label(
                            RichText::new(if stranger.has_code {
                                "It has another system code. To add it, enter this system's code \
                                 there."
                            } else {
                                "It has no system code yet. To add it, enter this system's code \
                                 there."
                            })
                            .color(theme::SOFT),
                        );
                    });
                });
            }
        });
    }

    fn card(&mut self, ui: &mut Ui, shared: &mut Shared, view: &View, computer: &Computer) {
        let device = computer.device;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::dot(
                    ui,
                    if computer.online {
                        theme::GOOD
                    } else {
                        theme::FAINT
                    },
                );
                let renaming = self.renaming.as_ref().is_some_and(|(id, _)| *id == device);
                if renaming {
                    self.rename(ui, shared, computer);
                } else {
                    ui.label(RichText::new(&computer.name).font(theme::strong(15.0)));
                }
                if computer.this_one {
                    theme::badge(ui, "This computer", theme::ACCENT);
                }
                if computer.locked {
                    theme::badge(ui, "Locked", theme::WARN);
                }
                if !computer.online {
                    theme::badge(ui, "Not running", theme::FAINT);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if renaming {
                        return;
                    }
                    let can_change =
                        computer.this_one || computer.online && computer.version.is_some();
                    let text = if computer.locked { "Unlock" } else { "Lock" };
                    let button = ui.add_enabled(can_change, theme::button(text));
                    let name = &computer.name;
                    if theme::named(button, format!("{text} {name}")).clicked() {
                        let locked = !computer.locked;
                        shared.change(Change::Lock { device, locked });
                    }
                    let rename = theme::button("Rename");
                    let rename = ui.add_enabled(can_change && !computer.locked, rename);
                    if theme::named(rename, format!("Rename {name}")).clicked() {
                        self.renaming = Some((device, computer.name.clone()));
                    }
                    if !computer.online && !computer.this_one {
                        let tip = "Do not show it any more until it is back";
                        let forget = theme::named(ui.button("Forget"), format!("Forget {name}"));
                        if forget.on_hover_text(tip).clicked() {
                            shared.engine.forget(device);
                        }
                    }
                });
            });
            ui.add_space(2.0);
            let sources = view
                .sources
                .iter()
                .filter(|source| source.id.device == device);
            let mut lines = Vec::new();
            for source in sources {
                let part = part_of(&source.name);
                lines.push(
                    match (source.online, source.running, source.listeners.len()) {
                        (false, ..) => format!("{part}: not running"),
                        (_, false, _) => format!("{part}: its audio device does not run"),
                        (.., 0) => format!("{part}: {} channels, nobody listens", source.channels),
                        _ => format!(
                            "{part}: {} channels, heard by {}",
                            source.channels,
                            source.listeners.join(", ")
                        ),
                    },
                );
            }
            for destination in view.destinations.iter().filter(|d| d.id.device == device) {
                lines.push(format!(
                    "{}: {}",
                    part_of(&destination.name),
                    destination.text
                ));
            }
            for line in &lines {
                theme::hint(ui, line);
            }
            let mut small = Vec::new();
            small.extend(computer.address.clone());
            match &computer.version {
                Some(version) => small.push(format!("version {version}")),
                None if computer.online => small.push("older version".into()),
                None => {}
            }
            if !small.is_empty() {
                let text = small.join("  \u{b7}  ");
                ui.label(RichText::new(text).size(12.0).color(theme::FAINT));
            }
        });
    }

    fn rename(&mut self, ui: &mut Ui, shared: &mut Shared, computer: &Computer) {
        let Some((device, text)) = &mut self.renaming else {
            return;
        };
        let edit = TextEdit::singleline(text)
            .id_salt("new name")
            .desired_width(220.0);
        let response = ui.add(edit);
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
        if !response.has_focus() && !enter && !escape {
            response.request_focus();
        }
        let fine = osa_desk::check_name(text.trim());
        let save = ui
            .add_enabled(fine.is_ok(), theme::primary("Save"))
            .clicked();
        let cancel = ui.button("Cancel").clicked() || escape;
        if (save || enter) && fine.is_ok() {
            let (device, name) = (*device, text.trim().to_owned());
            if name != computer.name {
                shared.change(Change::Rename { device, name });
            }
            self.renaming = None;
        } else if cancel {
            self.renaming = None;
        } else if let Err(problem) = fine
            && !text.is_empty()
        {
            ui.label(RichText::new(problem).color(theme::WARN));
        }
    }
}

/// Such as `Console` for `Stage/console`.
fn part_of(name: &str) -> String {
    let part = name.rsplit_once('/').map_or(name, |(_, part)| part);
    let mut letters = part.chars();
    let first = letters.next().map(|first| first.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}
