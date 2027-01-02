//! Saves how everything is connected, and brings that back.

use std::sync::Arc;
use std::time::Instant;

use egui::{RichText, ScrollArea, TextEdit, Ui};
use osa_desk::{Plan, Setup};

use super::{Shared, header};
use crate::theme;

#[derive(Default)]
pub struct SetupsPage {
    setups: Vec<Result<Setup, (String, String)>>,
    looked: Option<Instant>,
    name: String,
    /// Which one to delete, and which one to replace, once somebody confirms that.
    deleting: Option<String>,
    replacing: Option<Setup>,
}

impl SetupsPage {
    fn look(&mut self, shared: &mut Shared) {
        if self
            .looked
            .is_some_and(|looked| looked.elapsed().as_secs() < 2)
        {
            return;
        }
        self.looked = Some(Instant::now());
        match Setup::list() {
            Ok(names) => {
                let load = |name: String| Setup::load(&name).map_err(|err| (name, err.to_string()));
                self.setups = names.into_iter().map(load).collect();
            }
            Err(err) => {
                shared
                    .toasts
                    .say(Err(format!("The setups cannot be read: {err}")), None);
            }
        }
    }

    fn save(&mut self, shared: &mut Shared, setup: &Setup) {
        let result = setup.save();
        let said = match result {
            Ok(()) => Ok(format!("Saved the setup {}", setup.name)),
            Err(err) => Err(format!("{} was not saved: {err}", setup.name)),
        };
        shared.toasts.say(said, None);
        self.looked = None;
    }

    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        self.look(shared);
        header(
            ui,
            "Saved setups",
            "A setup remembers who plays what, every patch, the waiting times and all channel \
             names. Bring it back with one click, such as before each service.",
            |_| {},
        );
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label("Save how everything is now as");
                let edit = TextEdit::singleline(&mut self.name)
                    .id_salt("setup name")
                    .hint_text("Sunday service")
                    .desired_width(260.0);
                let response = ui.add(edit);
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let some = !self.name.trim().is_empty();
                let clicked = ui.add_enabled(some, theme::primary("Save")).clicked();
                if (enter || clicked) && some {
                    match Setup::capture(&self.name, &shared.view) {
                        Ok(setup) if setup.connections.is_empty() => {
                            let problem = "Nothing that plays is running, so there is nothing to \
                                           save yet";
                            shared.toasts.say(Err(problem.into()), None);
                        }
                        Ok(setup) => {
                            let same = |name: &str| name.eq_ignore_ascii_case(&setup.name);
                            let exists = self.setups.iter().any(|known| match known {
                                Ok(known) => same(&known.name),
                                Err((name, _)) => same(name),
                            });
                            if exists {
                                self.replacing = Some(setup);
                            } else {
                                self.save(shared, &setup);
                            }
                            self.name.clear();
                        }
                        Err(problem) => shared.toasts.say(Err(problem.to_string()), None),
                    }
                }
            });
        });
        ui.add_space(6.0);
        if self.setups.is_empty() {
            theme::nothing(
                ui,
                "No setups yet",
                "Connect everything the way you like it, and then save it here.",
            );
        }
        let setups = std::mem::take(&mut self.setups);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for setup in &setups {
                match setup {
                    Ok(setup) => self.card(ui, shared, setup),
                    Err((name, problem)) => self.damaged(ui, name, problem),
                }
            }
        });
        self.setups = setups;
        self.questions(ui, shared);
    }

    fn damaged(&mut self, ui: &mut Ui, name: &str, problem: &str) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).font(theme::strong(15.0)));
                ui.label(RichText::new(problem).color(theme::BAD));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let delete = theme::named(ui.button("Delete"), format!("Delete {name}"));
                    if delete.clicked() {
                        self.deleting = Some(name.to_owned());
                    }
                });
            });
        });
    }

    fn card(&mut self, ui: &mut Ui, shared: &mut Shared, setup: &Setup) {
        let view = Arc::clone(&shared.view);
        let plan = setup.plan(&view);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&setup.name).font(theme::strong(15.0)));
                if plan.changes.is_empty() && plan.problems.is_empty() {
                    theme::badge(ui, "In use", theme::GOOD);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let delete = ui.button("Delete");
                    if theme::named(delete, format!("Delete {}", setup.name)).clicked() {
                        self.deleting = Some(setup.name.clone());
                    }
                    let some = !plan.changes.is_empty();
                    let button = ui.add_enabled(some, theme::primary("Apply"));
                    let mut button = theme::named(button, format!("Apply {}", setup.name));
                    if !some {
                        button = button.on_disabled_hover_text("There is nothing to change");
                    }
                    if button.clicked() {
                        apply(shared, setup, &plan);
                    }
                });
            });
            for connection in &setup.connections {
                let source = connection.source_name.as_deref().unwrap_or("nothing");
                let mut text = format!("{} plays {source}", connection.destination_name);
                if !connection.patch.is_empty() {
                    text += ", patched";
                }
                if let Some(delay) = connection.delay_ms {
                    text += &format!(", waits {delay} ms");
                }
                theme::hint(ui, text);
            }
            for problem in &plan.problems {
                let text = format!("Cannot be brought back now: {problem}.");
                ui.label(RichText::new(text).size(13.0).color(theme::WARN));
            }
        });
    }

    fn questions(&mut self, ui: &Ui, shared: &mut Shared) {
        if let Some(name) = self.deleting.clone() {
            let text = format!("Delete the setup {name}? What plays now does not change.");
            match ask(ui, &text, "Delete") {
                Some(true) => {
                    let result = Setup::delete(&name);
                    let said = result.map(|()| format!("Deleted the setup {name}"));
                    shared.toasts.say(said.map_err(|err| err.to_string()), None);
                    (self.deleting, self.looked) = (None, None);
                }
                Some(false) => self.deleting = None,
                None => {}
            }
        } else if let Some(setup) = self.replacing.clone() {
            let text = format!(
                "There is a setup called {} already. Replace it?",
                setup.name
            );
            match ask(ui, &text, "Replace") {
                Some(true) => {
                    self.save(shared, &setup);
                    self.replacing = None;
                }
                Some(false) => self.replacing = None,
                None => {}
            }
        }
    }
}

fn apply(shared: &mut Shared, setup: &Setup, plan: &Plan) {
    let count = plan.changes.len();
    for change in plan.changes.clone() {
        let ticket = shared.change(change);
        shared.quiet.push(ticket);
    }
    let changes = if count == 1 { "change" } else { "changes" };
    let text = format!("Bringing back {}, with {count} {changes}", setup.name);
    shared.toasts.say(Ok(text), None);
}

/// Asks before something that cannot be taken back. None until there is an answer.
pub fn ask(ui: &Ui, text: &str, yes: &str) -> Option<bool> {
    let mut answer = None;
    let modal = theme::modal("question").show(ui.ctx(), |ui| {
        ui.set_width(360.0);
        ui.add(egui::Label::new(text).wrap());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add(theme::danger(yes)).clicked() {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    answer
}
