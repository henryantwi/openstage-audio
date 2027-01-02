//! The settings of the OSA Virtual Soundcard: how long it waits, and how it is doing.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use egui::{CollapsingHeader, Context, Frame, Margin, RichText, ScrollArea, TextEdit, Ui, vec2};
use osa_desk::programs;
use osa_live::report::{DestinationReport, Report, span};
use osa_live::settings::{self, Settings, Source};
use serde_json::{Value, json};

use crate::controller::{delay_slider, names_of, sentence};
use crate::engine::{Local, LocalWatch, Outcome, Tasks};
use crate::shell::Screen;
use crate::theme;
use crate::toast::Toasts;

const MOST_WIDTH: f32 = 680.0;
const LEAST_DELAY_MS: u16 = 5;
const OPEN_CONTROLLER: &str = "open the Controller";
const OPEN_FILE: &str = "open the settings file";

/// What people are typing in the part for special networks.
#[derive(Clone, Default, PartialEq)]
struct Typed {
    port: String,
    from: String,
    send_to: String,
}

impl Typed {
    fn of(settings: &Settings) -> Self {
        let text = |value: Option<String>| value.unwrap_or_default();
        Self {
            port: settings.port.to_string(),
            from: text(settings.from.map(|from| from.to_string())),
            send_to: text(settings.send_to.map(|to| to.to_string())),
        }
    }

    /// The lines for the settings file, or what is wrong.
    fn check(&self) -> Result<Vec<(&'static str, Option<String>)>, String> {
        let port = self.port.trim();
        if !port.parse::<u16>().is_ok_and(|port| port != 0) {
            return Err("The port must be a number from 1 to 65535".into());
        }
        let (from, to) = (self.from.trim(), self.send_to.trim());
        if !from.is_empty() && from.parse::<IpAddr>().is_err() {
            return Err(format!("{from} is not an address, such as 192.168.1.20"));
        }
        let is_address = to.parse::<IpAddr>().is_ok() || to.parse::<SocketAddr>().is_ok();
        if !to.is_empty() && !is_address {
            return Err(format!("{to} is not an address, such as 192.168.1.30"));
        }
        let some = |text: &str| (!text.is_empty()).then(|| text.to_owned());
        Ok(vec![
            ("port", some(port)),
            ("from", some(from)),
            ("send_to", some(to)),
        ])
    }
}

pub struct Soundcard {
    watch: LocalWatch,
    local: Arc<Local>,
    tasks: Tasks,
    /// Nothing here can be undone, as everything is easily set back.
    toasts: Toasts<()>,
    delay: Option<u16>,
    typed: Option<Typed>,
    special: bool,
}

impl Soundcard {
    pub fn new(ctx: &Context) -> osa_desk::Result<Self> {
        let watch = LocalWatch::start(ctx)?;
        Ok(Self {
            local: watch.get(),
            watch,
            tasks: Tasks::new(ctx),
            toasts: Toasts::default(),
            delay: None,
            typed: None,
            special: false,
        })
    }

    fn save(&mut self, changes: &[(&str, Option<String>)], done: &str) -> bool {
        let result = settings::change(changes);
        let worked = result.is_ok();
        let said = result.map(|()| done.to_owned());
        let said = said.map_err(|err| format!("The settings were not saved: {err}"));
        self.toasts.say(said, None);
        self.watch.look_again();
        worked
    }

    fn top(&mut self, ui: &mut Ui) {
        let local = Arc::clone(&self.local);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), egui::Sense::hover());
            theme::paint_sign(ui.painter(), rect);
            ui.add_space(4.0);
            theme::title(ui, "OSA Virtual Soundcard");
        });
        ui.add_space(6.0);
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (color, title, text) = state_of(&local);
            ui.horizontal(|ui| {
                theme::dot(ui, color);
                ui.add(egui::Label::new(RichText::new(title).font(theme::strong(15.0))).wrap());
            });
            theme::hint(ui, text);
            if let Some(report) = &local.sound_card
                && let Some(destination) = &report.destination
            {
                levels(ui, destination);
                health(ui, destination);
                outputs(ui, report);
            }
        });
    }

    fn delay_card(&mut self, ui: &mut Ui, settings: &Settings, locked: bool) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::heading(ui, "Waiting time");
            theme::hint(
                ui,
                "How long to hold audio before playing it. Longer survives a worse network, \
                 but everything is heard later. It changes at once, also while you listen.",
            );
            let now = settings.delay_ms as u16;
            let report = self.local.sound_card.as_ref();
            let least = report.and_then(|report| report.destination.as_ref());
            // A DAW with a large buffer needs more.
            let least = least.map_or(0, |destination| destination.least_delay_ms);
            let least = least.max(LEAST_DELAY_MS);
            let mut chosen = delay_slider(ui, &mut self.delay, now, least, !locked);
            ui.horizontal_wrapped(|ui| {
                for (value, name) in [(50, "Good cable"), (100, "Normal"), (300, "Wi-Fi")] {
                    let button =
                        egui::Button::selectable(now == value, format!("{name}: {value} ms"));
                    if ui.add_enabled(!locked && value >= least, button).clicked() && now != value {
                        chosen = Some(value);
                    }
                }
            });
            if let Some(delay) = chosen {
                let text = format!("The waiting time is {delay} ms now");
                self.save(&[("delay_ms", Some(delay.to_string()))], &text);
            }
        });
    }

    fn source_card(&mut self, ui: &mut Ui, settings: &Settings, locked: bool) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::heading(ui, "What your DAW gets");
            let choices = [
                (Source::Network, "network", "The channels from the network"),
                (
                    Source::Tones,
                    "tones",
                    "Test tones, to check your DAW without a console",
                ),
            ];
            for (source, word, text) in choices {
                let radio = egui::RadioButton::new(settings.source == source, text);
                if ui.add_enabled(!locked, radio).clicked() && settings.source != source {
                    self.save(&[("source", Some(word.into()))], REOPEN);
                }
            }
        });
    }

    fn special_card(&mut self, ui: &mut Ui, settings: &Settings, locked: bool) {
        let mut save = None;
        let typed = self.typed.get_or_insert_with(|| Typed::of(settings));
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let header = CollapsingHeader::new("For special networks");
            let opened = header.default_open(self.special).show(ui, |ui| {
                theme::hint(
                    ui,
                    "Leave these empty, unless your computers cannot find each other. With an \
                     address here, the Controller cannot change that connection.",
                );
                for (text, value, hint) in [
                    ("Only play audio from", &mut typed.from, "192.168.1.20"),
                    ("Always send the mix to", &mut typed.send_to, "192.168.1.30"),
                    ("Port to receive on", &mut typed.port, "47800"),
                ] {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [160.0, 24.0],
                            egui::Label::new(text).halign(egui::Align::Min),
                        );
                        let edit = TextEdit::singleline(value)
                            .id_salt(text)
                            .hint_text(hint)
                            .desired_width(180.0);
                        ui.add_enabled(!locked, edit);
                    });
                }
                ui.horizontal(|ui| {
                    let changed = *typed != Typed::of(settings);
                    let checked = typed.check();
                    let can = changed && checked.is_ok() && !locked;
                    if ui.add_enabled(can, theme::primary("Save")).clicked() {
                        save = checked.clone().ok();
                    }
                    if ui.add_enabled(changed, theme::button("Undo")).clicked() {
                        *typed = Typed::of(settings);
                    }
                    if let Err(problem) = checked {
                        ui.label(RichText::new(problem).color(theme::WARN));
                    }
                });
            });
            self.special = opened.fully_open();
        });
        if let Some(changes) = save
            && self.save(&changes, REOPEN)
        {
            self.typed = None;
        }
    }

    fn bottom(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let can = programs::path_of("osa-controller").is_ok();
            let button = theme::button("Open the Controller");
            let tip = "There you choose what each input plays, and see the whole system";
            if ui.add_enabled(can, button).on_hover_text(tip).clicked() {
                self.tasks.run(OPEN_CONTROLLER, || {
                    programs::launch("osa-controller", &[])?;
                    Ok(None)
                });
            }
        });
    }
}

const REOPEN: &str = "Saved. It counts once you open the audio device in your DAW again";

/// The colour, the headline and the explanation of how it is doing.
fn state_of(local: &Local) -> (egui::Color32, String, String) {
    if let Some(report) = &local.sound_card {
        let tones = report.notes.get("test_tones") == Some(&Value::Bool(true));
        if tones {
            let text = "Your DAW gets a different tone on each input.";
            return (theme::GOOD, "Playing test tones".into(), text.into());
        }
        let destination = report.destination.clone().unwrap_or_default();
        if destination.status == "playing" {
            let source = destination.source.unwrap_or_else(|| "the network".into());
            let text = "Your DAW gets these channels now.";
            return (theme::GOOD, format!("Playing {source}"), text.into());
        }
        let text = sentence(&destination.text);
        return (
            theme::WARN,
            "Your DAW uses it, but hears nothing".into(),
            text,
        );
    }
    if local.driver.is_some() {
        let text = "Choose OpenStage Audio as the ASIO device in your DAW. What you set here \
                    is remembered.";
        return (theme::FAINT, "Ready, and not in use".into(), text.into());
    }
    let text = "Run the OpenStage Audio installer on this computer, and your DAW can use it.";
    (
        theme::WARN,
        "Not installed on this computer".into(),
        text.into(),
    )
}

/// A small meter for each input.
fn levels(ui: &mut Ui, destination: &DestinationReport) {
    const GAP: f32 = 2.0;
    let count = destination.levels_db.len().max(1) as f32;
    let width = ((ui.available_width() - GAP * count) / count).clamp(2.0, 12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for (index, &level) in destination.levels_db.iter().enumerate() {
            let text = format!("Input {}: {}", index + 1, theme::level_text(level));
            theme::meter(ui, vec2(width, 34.0), level).on_hover_text(text);
        }
    });
}

fn health(ui: &mut Ui, destination: &DestinationReport) {
    if destination.played_seconds == 0 {
        return;
    }
    let time = match destination.played_seconds {
        seconds if seconds < 120 => format!("{seconds} seconds"),
        seconds => format!("{} minutes", seconds / 60),
    };
    let (text, color) = match destination.silent_ms {
        0 => (format!("No audio missing in {time}"), theme::GOOD),
        ms => (
            format!("{} of audio missing in {time}", span(ms)),
            theme::WARN,
        ),
    };
    ui.label(RichText::new(text).color(color))
        .on_hover_text(format!(
            "{} packets late, {} missing, {} repaired.\nThe longest pause of the network lately: \
         {} ms.",
            destination.packets_late,
            destination.packets_missing,
            destination.packets_recovered,
            destination.longest_pause_ms
        ));
}

/// Who gets what the DAW plays.
fn outputs(ui: &mut Ui, report: &Report) {
    let Some(source) = &report.source else { return };
    let text = match source.listeners.as_slice() {
        [] => "Nobody listens to the mix on outputs 1 and 2.".to_owned(),
        listeners => format!("Outputs 1 and 2 go to {}.", names_of(listeners)),
    };
    theme::hint(ui, text);
}

impl Screen for Soundcard {
    fn ui(&mut self, ui: &mut Ui) {
        self.local = self.watch.get();
        for (_, outcome) in self.tasks.finished() {
            if let Outcome::Said(Err(problem)) = outcome {
                self.toasts.say(Err(problem), None);
            }
        }
        let local = Arc::clone(&self.local);
        let margin = Margin::symmetric(20, 18);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BACKGROUND).inner_margin(margin))
            .show(ui, |ui| {
                // Long lines are hard to read, so everything stays in the middle.
                let room = ui.available_width() - 14.0;
                let edge = ((room - MOST_WIDTH) / 2.0).max(0.0);
                let scroll = ScrollArea::vertical().auto_shrink(false);
                scroll.show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.add_space(edge);
                        ui.vertical(|ui| {
                    ui.set_width(room.min(MOST_WIDTH));
                    self.top(ui);
                    let locked = local
                        .computer
                        .as_ref()
                        .is_some_and(|computer| computer.locked);
                    if locked {
                        let text = "This computer is locked. Unlock it in the Controller to \
                                    change anything.";
                        ui.label(RichText::new(text).color(theme::WARN));
                    }
                    match &local.settings {
                        None => {}
                        Some(Ok(settings)) => {
                            self.delay_card(ui, settings, locked);
                            self.source_card(ui, settings, locked);
                            self.special_card(ui, settings, locked);
                        }
                        Some(Err(problem)) => self.damaged(ui, problem),
                    }
                    self.bottom(ui);
                    });
                    })
                });
            });
        let _ = self.toasts.show(ui);
    }

    fn show(&mut self, page: &str) -> Result<(), String> {
        match page {
            "settings" => self.special = false,
            "special" => self.special = true,
            _ => {
                return Err(format!(
                    "there is no page {page:?}. There is: settings, special"
                ));
            }
        }
        Ok(())
    }

    fn state(&self) -> Value {
        let (_, title, text) = state_of(&self.local);
        let settings = self.local.settings.as_ref();
        let settings = settings.map(|settings| match settings {
            Ok(settings) => json!({
                "delay_ms": settings.delay_ms,
                "source": match settings.source {
                    Source::Network => "network",
                    Source::Tones => "tones",
                },
                "port": settings.port,
                "from": settings.from,
                "send_to": settings.send_to,
            }),
            Err(problem) => json!({"problem": problem}),
        });
        json!({
            "title": title,
            "text": text,
            "installed": self.local.driver,
            "settings": settings,
            "running": self.local.sound_card,
            "messages": self.toasts.texts(),
        })
    }

    fn hide(&mut self, _: bool) {}
}

impl Soundcard {
    /// What to do about a settings file that somebody made a mistake in.
    fn damaged(&mut self, ui: &mut Ui, problem: &str) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::heading(ui, "The settings file has a mistake");
            ui.add(egui::Label::new(RichText::new(problem).color(theme::WARN)).wrap());
            ui.horizontal(|ui| {
                if ui.add(theme::primary("Use the normal settings")).clicked() {
                    let result = settings::path().ok_or(std::io::ErrorKind::NotFound.into());
                    let result = result.and_then(|path| {
                        osa_live::write_file(&path, settings::TEMPLATE.as_bytes())
                    });
                    let said = result.map(|()| REOPEN.to_owned());
                    let said = said.map_err(|err| format!("They were not saved: {err}"));
                    self.toasts.say(said, None);
                    self.typed = None;
                    self.watch.look_again();
                }
                if ui.button("Open the file").clicked() {
                    self.tasks.run(OPEN_FILE, || {
                        let path = settings::path().ok_or("there is no such file")?;
                        std::process::Command::new("notepad.exe")
                            .arg(path)
                            .spawn()?;
                        Ok(None)
                    });
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked_before_they_are_saved() {
        let mut typed = Typed::of(&Settings::default());
        let lines = typed.check().unwrap();
        assert_eq!(lines[0], ("port", Some("47800".into())));
        assert_eq!(lines[1], ("from", None));
        typed.send_to = "192.168.1.30:5000".into();
        assert!(typed.check().is_ok());
        typed.from = "stage".into();
        assert!(typed.check().unwrap_err().contains("stage"));
        typed.from.clear();
        typed.port = "0".into();
        assert!(typed.check().is_err());
    }
}
