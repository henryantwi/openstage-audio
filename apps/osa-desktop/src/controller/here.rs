//! This computer: its name, its system code, and the programs that run on it.

use std::sync::Arc;

use egui::{ComboBox, DragValue, RichText, ScrollArea, TextEdit, Ui};
use osa_control::SystemCode;
use osa_desk::Change;
use osa_desk::programs::{self, Device, PLAYER, SENDER, Sending};
use osa_live::report::Report;
use osa_live::settings::Speakers;

use super::setups::ask;
use super::{Shared, header};
use crate::engine::Local;
use crate::theme;

/// The names of the things that are done behind this page.
const START_SENDER: &str = "start the sender";
const STOP_SENDER: &str = "stop the sender";
const START_PLAYER: &str = "start the player";
const STOP_PLAYER: &str = "stop the player";
const AUTOSTART: &str = "start with Windows";
const SOUNDCARD: &str = "open the sound card settings";
/// The program with the settings of the sound card.
const SOUNDCARD_PROGRAM: &str = "osa-soundcard";
const MOST_CHANNELS: u16 = 64;

type Found = Option<Result<Vec<Device>, String>>;

#[derive(Default)]
pub struct HerePage {
    /// What the sender and the player could use, once somebody wants to know.
    pub(super) inputs: Found,
    pub(super) outputs: Found,
    /// What people are typing as the name of this computer.
    name: Option<String>,
    code: String,
    show_code: bool,
    /// Whether to offer another code although there is one.
    other_code: bool,
    /// A code that waits until somebody confirms that it replaces the old one.
    replacing: Option<SystemCode>,
    sending: Option<Sending>,
    /// The waiting time while somebody moves its slider.
    delay: Option<u16>,
    /// A program of this locked computer that somebody wants to stop.
    stopping: Option<&'static str>,
}

fn status(ui: &mut Ui, good: bool, text: &str) {
    ui.horizontal(|ui| {
        theme::dot(ui, if good { theme::GOOD } else { theme::FAINT });
        ui.add(egui::Label::new(text).wrap());
    });
}

/// A card with a name.
fn card(ui: &mut Ui, title: &str, text: &str, inside: impl FnOnce(&mut Ui)) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        theme::heading(ui, title);
        if !text.is_empty() {
            theme::hint(ui, text);
        }
        ui.add_space(2.0);
        inside(ui);
    });
}

fn device_of(report: &Report) -> &str {
    let device = report
        .notes
        .get("device")
        .and_then(|device| device.as_str());
    device.unwrap_or("its device")
}

/// A list of devices that is only looked up when somebody opens it, as that opens each
/// audio driver for a moment. Returns what was chosen, where the inner None is `first`.
fn choose_device(
    ui: &mut Ui,
    shared: &mut Shared,
    program: &'static str,
    found: &mut Found,
    chosen: Option<&str>,
    first: &str,
) -> Option<Option<Device>> {
    let mut choice = None;
    ComboBox::from_id_salt((program, "device"))
        .width(330.0)
        .selected_text(chosen.unwrap_or(first))
        .show_ui(ui, |ui| {
            if ui.selectable_label(chosen.is_none(), first).clicked() {
                choice = Some(None);
            }
            match found {
                None => {
                    shared.tasks.find_devices(program);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for audio devices\u{2026}");
                    });
                }
                Some(Ok(devices)) => {
                    for device in devices.iter() {
                        let is_it = chosen == Some(device.name.as_str());
                        let text = match device.channels {
                            0 => format!("{} ({})", device.name, device.system),
                            count => {
                                format!("{} ({}, {count} channels)", device.name, device.system)
                            }
                        };
                        if ui.selectable_label(is_it, text).clicked() {
                            choice = Some(Some(device.clone()));
                        }
                    }
                }
                Some(Err(problem)) => {
                    ui.label(RichText::new(problem.as_str()).color(theme::WARN));
                }
            }
        });
    let again = ui.add_enabled(found.is_some(), theme::button("Look again"));
    if again
        .on_hover_text("Finds devices that were plugged in since")
        .clicked()
    {
        *found = None;
        shared.tasks.find_devices(program);
    }
    choice
}

impl HerePage {
    /// Forgets what is half done.
    pub fn leave(&mut self) {
        (self.delay, self.stopping) = (None, None);
    }

    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let local = Arc::clone(&shared.local);
        header(
            ui,
            "This computer",
            "What this computer is called, and what it does in the system.",
            |_| {},
        );
        if !local.ready {
            return;
        }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.name_card(ui, shared, &local);
            self.code_card(ui, shared, &local);
            self.sender_card(ui, shared, &local);
            self.player_card(ui, shared, &local);
            soundcard_card(ui, shared, &local);
            network_card(ui, &local);
        });
        if let Some(code) = self.replacing.clone() {
            let text = "Replace the system code of this computer? It can only hear and change \
                        computers with the same code, so the others need the new one too. \
                        Audio between them stops until then.";
            match ask(ui, text, "Replace the code") {
                Some(true) => {
                    self.replacing = None;
                    self.use_code(shared, &code);
                }
                Some(false) => self.replacing = None,
                None => {}
            }
        }
        if let Some(program) = self.stopping {
            let text = "This computer is locked, so that nobody interrupts it by accident. \
                        Stop anyway? The audio stops at once.";
            match ask(ui, text, "Stop") {
                Some(true) => {
                    self.stopping = None;
                    stop(shared, program);
                }
                Some(false) => self.stopping = None,
                None => {}
            }
        }
    }

    fn name_card(&mut self, ui: &mut Ui, shared: &mut Shared, local: &Local) {
        let Some(computer) = &local.computer else {
            card(
                ui,
                "Name",
                "The files of this computer cannot be read.",
                |_| {},
            );
            return;
        };
        let text = "Other computers see this name, so call it after its place, such as Stage \
                    or Studio.";
        card(ui, "Name", text, |ui| {
            let mut text = self.name.clone().unwrap_or_else(|| computer.name.clone());
            let mut save = false;
            ui.horizontal(|ui| {
                let edit = TextEdit::singleline(&mut text)
                    .id_salt("computer name")
                    .desired_width(260.0);
                let response = ui.add_enabled(!computer.locked, edit);
                if response.changed() {
                    self.name = Some(text.clone());
                }
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let fine = osa_desk::check_name(text.trim());
                let is_new = text.trim() != computer.name;
                let can = is_new && fine.is_ok() && !computer.locked;
                save = ui.add_enabled(can, theme::primary("Save")).clicked() || enter && can;
                if computer.locked {
                    ui.label(RichText::new("This computer is locked").color(theme::WARN));
                } else if let Err(problem) = fine {
                    ui.label(RichText::new(problem).color(theme::WARN));
                }
            });
            if save {
                let me = shared
                    .view
                    .computers
                    .iter()
                    .find(|computer| computer.this_one);
                if let Some(device) = me.map(|me| me.device) {
                    let name = text.trim().to_owned();
                    shared.change(Change::Rename { device, name });
                    self.name = None;
                }
            }
        });
    }

    fn use_code(&mut self, shared: &mut Shared, code: &SystemCode) {
        let said = match osa_live::save_code(code) {
            Ok(()) => {
                self.code.clear();
                self.other_code = false;
                Ok("This computer has the system code now".to_owned())
            }
            Err(err) => Err(format!("The system code was not saved: {err}")),
        };
        shared.toasts.say(said, None);
        shared.watch.look_again();
    }

    fn code_card(&mut self, ui: &mut Ui, shared: &mut Shared, local: &Local) {
        let text = "All computers of a system share one code. Keep it to yourself: whoever \
                    has it can hear and change everything.";
        card(ui, "System code", text, |ui| {
            let has_one = local.code.is_some() || local.code_problem.is_some();
            match (&local.code, &local.code_problem) {
                (Some(code), _) => self.known_code(ui, code),
                (None, None) => {
                    let mut others = shared.view.strangers.iter().filter(|other| other.has_code);
                    if let Some(other) = others.next() {
                        let text = format!(
                            "{} has a code already. If it is yours, look the code up there, and \
                             enter it here.",
                            other.name
                        );
                        ui.label(RichText::new(text).color(theme::ACCENT));
                    }
                }
                (None, Some(problem)) => {
                    ui.label(RichText::new(problem).color(theme::BAD));
                }
            }
            if local.code.is_some() && !self.other_code {
                return;
            }
            ui.horizontal(|ui| {
                let edit = TextEdit::singleline(&mut self.code)
                    .id_salt("system code")
                    .hint_text("Enter the code of your other computers")
                    .desired_width(330.0);
                let response = ui.add(edit);
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let some = !self.code.trim().is_empty();
                let clicked = ui
                    .add_enabled(some, theme::primary("Use this code"))
                    .clicked();
                if some && (clicked || enter) {
                    match SystemCode::parse(&self.code) {
                        Ok(code) if has_one => self.replacing = Some(code),
                        Ok(code) => self.use_code(shared, &code),
                        Err(problem) => shared.toasts.say(Err(problem.to_string()), None),
                    }
                }
            });
            ui.horizontal(|ui| {
                let tip = "For the first computer of a system. The others get the same code";
                if ui.button("Make a new code").on_hover_text(tip).clicked() {
                    let code = osa_live::new_code();
                    self.show_code = true;
                    if has_one {
                        self.replacing = Some(code);
                    } else {
                        self.use_code(shared, &code);
                    }
                }
                if local.code.is_some() && ui.button("Cancel").clicked() {
                    self.other_code = false;
                    self.code.clear();
                }
            });
        });
    }

    fn known_code(&mut self, ui: &mut Ui, code: &str) {
        ui.horizontal(|ui| {
            if self.show_code {
                ui.label(RichText::new(code).monospace().size(17.0));
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(code.to_owned());
                }
            } else {
                theme::dot(ui, theme::GOOD);
                ui.label("This computer has a code.");
            }
            let text = if self.show_code {
                "Hide the code"
            } else {
                "Show the code"
            };
            if ui.button(text).clicked() {
                self.show_code = !self.show_code;
            }
            if !self.other_code && ui.button("Use another code\u{2026}").clicked() {
                self.other_code = true;
            }
        });
        if self.show_code {
            theme::hint(ui, "Enter it on your other computers, on this same page.");
        }
    }

    fn sender_card(&mut self, ui: &mut Ui, shared: &mut Shared, local: &Local) {
        let text = "Turn this on at the computer beside the console. It sends the channels of \
                    an audio device to the others.";
        card(ui, "Send a console", text, |ui| {
            if !local.has_sender {
                theme::hint(ui, "The sender is not installed on this computer.");
                return;
            }
            let locked = is_locked(local);
            let saved = self
                .sending
                .get_or_insert_with(|| local.sending.clone().unwrap_or_default());
            // None if it was started by an older version, which does not say how.
            let options = match &local.sender {
                Some(report) => programs::options_of(report),
                None => Some(saved.options()),
            };
            if let Some(report) = &local.sender {
                // Somebody may have started it in another way than it was chosen here.
                if let Some(now) = options.as_deref().and_then(Sending::of) {
                    *saved = now;
                }
                let source = report.source.clone().unwrap_or_default();
                let text = if source.running {
                    let heard = match source.listeners.as_slice() {
                        [] => "nobody listens".to_owned(),
                        listeners => format!("heard by {}", names_of(listeners)),
                    };
                    let (count, device) = (source.channels, device_of(report));
                    format!("Sending {count} channels of {device}, {heard}")
                } else {
                    format!("Waiting for {}", device_of(report))
                };
                status(ui, source.running, &text);
            } else {
                let mut sending = saved.clone();
                ui.add_enabled_ui(!locked, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Device");
                        let now = sending.device.clone();
                        let now = now.as_deref();
                        let tones = "Test tones";
                        if let Some(chosen) =
                            choose_device(ui, shared, SENDER, &mut self.inputs, now, tones)
                        {
                            sending = Sending {
                                system: chosen.as_ref().map(|device| device.system.clone()),
                                device: chosen.map(|device| device.name),
                                channels: None,
                            };
                        }
                    })
                });
                ui.add_enabled_ui(!locked, |ui| {
                    ui.horizontal(|ui| {
                        let mut all = sending.channels.is_none();
                        let text = "All its channels";
                        if theme::switch(ui, all, !locked, text).clicked() {
                            all = !all;
                            sending.channels =
                                (!all).then(|| 8.min(most_channels(&self.inputs, &sending)));
                        }
                        if let Some(channels) = &mut sending.channels {
                            ui.label("Only the first");
                            let most = most_channels(&self.inputs, &Sending::clone(saved));
                            ui.add(DragValue::new(channels).range(1..=most).speed(0.1));
                        }
                    })
                });
                if *saved != sending {
                    *saved = sending;
                }
            }
            let sending = saved.clone();
            ui.horizontal(|ui| {
                if local.sender.is_some() {
                    let busy = shared.tasks.is_busy(STOP_SENDER);
                    if ui
                        .add_enabled(!busy, theme::button("Stop sending"))
                        .clicked()
                    {
                        if locked {
                            self.stopping = Some(SENDER);
                        } else {
                            stop(shared, SENDER);
                        }
                    }
                    wait(ui, busy);
                } else {
                    let busy = shared.tasks.is_busy(START_SENDER);
                    if ui
                        .add_enabled(!busy, theme::primary("Start sending"))
                        .clicked()
                    {
                        let (sending, starts) = (sending.clone(), local.sender_starts);
                        shared.tasks.run(START_SENDER, move || {
                            sending.save()?;
                            if starts {
                                programs::start_with_windows(SENDER, &sending.options())?;
                            }
                            programs::start(SENDER, &sending.options())?;
                            Ok(Some(
                                "The sender runs now, also when this window is closed".into(),
                            ))
                        });
                    }
                    wait(ui, busy);
                }
                ui.add_space(8.0);
                let runs = local.sender.is_some();
                autostart(ui, shared, SENDER, local.sender_starts, locked, move || {
                    let options = options.ok_or(
                        "an older version is running, which does not say what it sends. Stop it, \
                         choose the device here, and start it again",
                    )?;
                    if !runs {
                        sending.save()?;
                    }
                    Ok(options)
                });
            });
        });
    }

    fn player_settings(
        &mut self,
        ui: &mut Ui,
        shared: &mut Shared,
        speakers: &Speakers,
        locked: bool,
    ) {
        let save = |shared: &mut Shared, speakers: Speakers| {
            if let Err(err) = speakers.save() {
                let problem = format!("This was not saved: {err}");
                shared.toasts.say(Err(problem), None);
            }
            shared.watch.look_again();
        };
        ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal(|ui| {
                ui.label("Play on");
                let now = speakers.device.as_deref();
                let first = "The default output of Windows";
                if let Some(chosen) =
                    choose_device(ui, shared, PLAYER, &mut self.outputs, now, first)
                {
                    let device = chosen.map(|device| device.name);
                    save(
                        shared,
                        Speakers {
                            device,
                            ..speakers.clone()
                        },
                    );
                }
            })
        });
        let least = Speakers::LEAST_DELAY_MS;
        let chosen = ui.horizontal(|ui| {
            ui.label("Waiting time");
            delay_slider(ui, &mut self.delay, speakers.delay_ms, least, !locked)
        });
        if let Some(delay_ms) = chosen.inner {
            save(
                shared,
                Speakers {
                    delay_ms,
                    ..speakers.clone()
                },
            );
        }
    }

    fn player_card(&mut self, ui: &mut Ui, shared: &mut Shared, local: &Local) {
        let text = "Turn this on at the computer that streams. It plays the mix that comes \
                    back, in a small window that OBS can capture.";
        card(ui, "Play a mix", text, |ui| {
            if !local.has_player {
                theme::hint(ui, "The mix player is not installed on this computer.");
                return;
            }
            let locked = is_locked(local);
            if let Some(destination) = local.player.as_ref().and_then(|p| p.destination.as_ref()) {
                status(ui, destination.status == "playing", &destination.text);
            }
            if local.speakers.is_none() {
                let text = "Its settings cannot be read now: speakers.txt in the folder of \
                            OpenStage Audio. Delete that file if this stays so.";
                ui.add(egui::Label::new(RichText::new(text).color(theme::WARN)).wrap());
            }
            if let Some(speakers) = &local.speakers {
                self.player_settings(ui, shared, speakers, locked);
            }
            ui.horizontal(|ui| {
                if local.player.is_some() {
                    let busy = shared.tasks.is_busy(STOP_PLAYER);
                    if ui
                        .add_enabled(!busy, theme::button("Stop playing"))
                        .clicked()
                    {
                        if locked {
                            self.stopping = Some(PLAYER);
                        } else {
                            stop(shared, PLAYER);
                        }
                    }
                    wait(ui, busy);
                } else {
                    let busy = shared.tasks.is_busy(START_PLAYER);
                    if ui
                        .add_enabled(
                            !busy && local.speakers.is_some(),
                            theme::primary("Start playing"),
                        )
                        .clicked()
                    {
                        shared.tasks.run(START_PLAYER, || {
                            programs::start(PLAYER, &[])?;
                            Ok(Some("The mix player runs now".into()))
                        });
                    }
                    wait(ui, busy);
                }
                ui.add_space(8.0);
                let on = local.player_starts;
                autostart(ui, shared, PLAYER, on, locked, || Ok(Vec::new()));
            });
        });
    }
}

fn is_locked(local: &Local) -> bool {
    local
        .computer
        .as_ref()
        .is_some_and(|computer| computer.locked)
}

fn stop(shared: &mut Shared, program: &'static str) {
    let (task, text) = match program {
        SENDER => (STOP_SENDER, "Nothing is sent from here any more"),
        _ => (STOP_PLAYER, "The mix is not played here any more"),
    };
    shared.tasks.run(task, move || {
        programs::stop(program)?;
        Ok(Some(text.into()))
    });
}

/// How many channels the chosen device has, as far as anybody knows.
fn most_channels(found: &Found, sending: &Sending) -> u16 {
    let Some(Ok(devices)) = found else {
        return MOST_CHANNELS;
    };
    let chosen = devices.iter().find(|device| {
        Some(&device.name) == sending.device.as_ref()
            && Some(&device.system) == sending.system.as_ref()
    });
    let count = chosen
        .map(|device| device.channels)
        .filter(|&count| count > 0);
    count.unwrap_or(MOST_CHANNELS).min(MOST_CHANNELS)
}

fn wait(ui: &mut Ui, busy: bool) {
    if busy {
        ui.spinner();
    }
}

/// A slider for the waiting time, which only says so once people let go of it.
pub fn delay_slider(
    ui: &mut Ui,
    moved: &mut Option<u16>,
    now: u16,
    least: u16,
    enabled: bool,
) -> Option<u16> {
    let mut value = moved.unwrap_or(now);
    ui.spacing_mut().slider_width = 200.0;
    let slider = egui::Slider::new(&mut value, least..=500)
        .suffix(" ms")
        .update_while_editing(false);
    let response = ui.add_enabled(enabled, slider);
    let info = || egui::WidgetInfo::slider(enabled, value.into(), "Waiting time");
    response.widget_info(info);
    let response = response.on_hover_text(
        "How long to wait for late audio before playing it. Longer survives a worse network, \
         but everything is heard later.",
    );
    if response.changed() {
        *moved = Some(value);
    }
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        *moved = None;
    }
    if response.dragged() || response.has_focus() {
        return None;
    }
    moved.take().filter(|&value| value != now)
}

fn autostart(
    ui: &mut Ui,
    shared: &mut Shared,
    program: &'static str,
    on: bool,
    locked: bool,
    options: impl FnOnce() -> osa_desk::Result<Vec<String>> + Send + 'static,
) {
    let enabled = !locked && !shared.tasks.is_busy(AUTOSTART);
    if !theme::switch(ui, on, enabled, "Start with Windows").clicked() {
        return;
    }
    shared.tasks.run(AUTOSTART, move || {
        if on {
            programs::do_not_start_with_windows(program)?;
            return Ok(Some("It does not start with Windows any more".into()));
        }
        programs::start_with_windows(program, &options()?)?;
        Ok(Some("It starts with Windows from now on".into()))
    });
}

fn soundcard_card(ui: &mut Ui, shared: &mut Shared, local: &Local) {
    let text = "Brings the channels into your DAW, and its stereo mix back out. Choose \
                OpenStage Audio as the ASIO device there.";
    card(ui, "OSA Virtual Soundcard", text, |ui| {
        match (&local.driver, &local.sound_card) {
            (_, Some(report)) => {
                let destination = report.destination.clone().unwrap_or_default();
                let text = format!("A DAW uses it. {}", sentence(&destination.text));
                status(ui, destination.status == "playing", &text);
            }
            (Some(_), None) => status(ui, false, "It is installed, and no DAW uses it now."),
            (None, None) => status(ui, false, "It is not installed on this computer."),
        }
        let can = programs::path_of(SOUNDCARD_PROGRAM).is_ok();
        if ui
            .add_enabled(can, theme::button("Open its settings"))
            .clicked()
        {
            shared.tasks.run(SOUNDCARD, || {
                programs::launch(SOUNDCARD_PROGRAM, &[])?;
                Ok(None)
            });
        }
    });
}

/// Who listens, without their addresses.
pub fn names_of(listeners: &[String]) -> String {
    let name = |listener: &String| match listener.rsplit_once(" (") {
        Some((name, _)) => name.to_owned(),
        None => listener.clone(),
    };
    listeners.iter().map(name).collect::<Vec<_>>().join(", ")
}

/// Starts with a capital and ends with a full stop.
pub fn sentence(text: &str) -> String {
    let mut letters = text.trim_end_matches('.').chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}

fn network_card(ui: &mut Ui, local: &Local) {
    card(ui, "Network", "", |ui| {
        let all = local.adapters.iter();
        let adapters: Vec<_> = all
            .filter(|adapter| !adapter.address.is_loopback())
            .collect();
        if adapters.is_empty() {
            status(ui, false, "This computer is not connected to any network.");
        }
        for adapter in &adapters {
            let kind = if adapter.wireless { "Wi-Fi" } else { "Cable" };
            let speed = match adapter.speed / 1_000_000 {
                0 => String::new(),
                megabits => format!(", {megabits} Mbit/s"),
            };
            status(ui, true, &format!("{kind}: {}{speed}", adapter.address));
        }
        if !adapters.is_empty() && adapters.iter().all(|adapter| adapter.wireless) {
            theme::hint(
                ui,
                "Wi-Fi is fine for trying things out. For a service, use a cable: Wi-Fi can \
                 pause for a moment, and that is heard as a gap.",
            );
        }
        if local.firewall.open == Some(true) && local.firewall.problems.is_empty() {
            status(
                ui,
                true,
                "The Windows firewall lets OpenStage Audio through.",
            );
        }
        for problem in &local.firewall.problems {
            ui.horizontal_top(|ui| {
                theme::dot(ui, theme::WARN);
                let text = RichText::new(problem).color(theme::WARN);
                ui.add(egui::Label::new(text).wrap());
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_limit_how_many_channels_there_are() {
        let sending = Sending {
            device: Some("USB".into()),
            system: Some("ASIO".into()),
            channels: None,
        };
        let device = |system: &str, channels| Device {
            name: "USB".into(),
            system: system.into(),
            channels,
        };
        let found = Some(Ok(vec![device("WASAPI", 2), device("ASIO", 48)]));
        assert_eq!(most_channels(&found, &sending), 48);
        assert_eq!(most_channels(&None, &sending), MOST_CHANNELS);
        assert_eq!(sentence("playing Stage/console"), "Playing Stage/console.");
    }
}
