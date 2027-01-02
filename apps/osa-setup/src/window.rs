//! The window of the installer. It has one button that matters.

use std::sync::mpsc::{Receiver, channel};

use egui::{Context, Frame, Margin, RichText, Ui, vec2};
use osa_desktop::shell::{Leaving, Screen};
use osa_desktop::theme;
use serde_json::{Value, json};

use crate::install::installed;
use crate::system;
use crate::work::{self, Task};

const VERSION: &str = env!("CARGO_PKG_VERSION");

enum State {
    Ready,
    Busy(Receiver<std::result::Result<Option<String>, String>>),
    /// With what people still have to do, if anything.
    Done(Option<String>),
    Failed(String),
}

pub struct Setup {
    ctx: Context,
    state: State,
    removing: bool,
    with_settings: bool,
    /// The version that is installed now, which is empty for the oldest one.
    before: Option<String>,
    /// Whether this can install anything.
    has_files: std::result::Result<(), String>,
    /// What people should know before they install.
    warning: Option<String>,
    /// Who opened this and who is logged in, if that is not the same.
    other_user: Option<(String, String)>,
}

impl Setup {
    pub fn new(ctx: &Context, removing: bool) -> osa_desk::Result<Self> {
        let before = system::programs()
            .ok()
            .and_then(|folder| installed(&folder));
        Ok(Self {
            ctx: ctx.clone(),
            state: State::Ready,
            removing,
            with_settings: false,
            before: before.map(|installed| installed.version),
            warning: work::warning(),
            other_user: system::other_user(),
            has_files: work::package().map(drop).map_err(|err| err.to_string()),
        })
    }

    fn start(&mut self) {
        let task = if self.removing {
            let with_settings = self.with_settings;
            Task::Uninstall { with_settings }
        } else {
            Task::Install
        };
        let (done, result) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = done.send(work::work(task).map_err(|err| err.to_string()));
            ctx.request_repaint();
        });
        self.state = State::Busy(result);
    }

    fn headline(&self) -> String {
        match (&self.state, self.removing, &self.before) {
            (State::Ready, true, _) => "Remove OpenStage Audio?".into(),
            (State::Ready, _, None) => format!("Install OpenStage Audio {VERSION}"),
            (State::Ready, _, Some(before)) if before == VERSION => {
                format!("OpenStage Audio {VERSION} is installed")
            }
            (State::Ready, _, Some(_)) => format!("Update OpenStage Audio to {VERSION}"),
            (State::Busy(_), true, _) => "Removing\u{2026}".into(),
            (State::Busy(_), false, _) => "Installing\u{2026}".into(),
            (State::Done(_), true, _) => "OpenStage Audio is gone".into(),
            (State::Done(_), false, _) => "OpenStage Audio is ready".into(),
            (State::Failed(_), ..) => "That did not work".into(),
        }
    }

    fn what_comes(ui: &mut Ui) {
        for (name, text) in [
            (
                "OSA Controller",
                "Connects your computers, patches channels and shows problems.",
            ),
            (
                "OSA Virtual Soundcard",
                "The audio device that your DAW sees.",
            ),
            (
                "Sender and mix player",
                "For the computer beside the console, and the one that streams.",
            ),
        ] {
            ui.horizontal_top(|ui| {
                theme::dot(ui, theme::ACCENT);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(name).font(theme::strong(14.0)));
                    theme::hint(ui, text);
                });
            });
        }
    }

    /// The work may have ended, also while nobody sees this window.
    fn take_result(&mut self) {
        if let State::Busy(result) = &self.state
            && let Ok(result) = result.try_recv()
        {
            self.state = match result {
                Ok(more) => State::Done(more),
                Err(problem) => State::Failed(problem),
            };
        }
    }

    fn ready(&mut self, ui: &mut Ui) {
        if let Some(users) = &self.other_user {
            let problem = work::wrong_user(users, self.removing);
            ui.add(egui::Label::new(RichText::new(problem).color(theme::WARN)).wrap());
            ui.add_space(6.0);
        }
        if self.removing {
            ui.label("This removes all its programs and the audio device from this computer.");
            ui.add_space(6.0);
            let text = "Also delete my settings, setups and logs";
            if theme::switch(ui, self.with_settings, true, text).clicked() {
                self.with_settings = !self.with_settings;
            }
            if self.with_settings {
                let text = "This cannot be undone. The system code is deleted too, so look it \
                            up first if no other computer has it.";
                ui.add(egui::Label::new(RichText::new(text).color(theme::WARN)).wrap());
            }
            return;
        }
        if let Err(problem) = &self.has_files {
            ui.add(egui::Label::new(RichText::new(problem).color(theme::WARN)).wrap());
            return;
        }
        Self::what_comes(ui);
        ui.add_space(6.0);
        theme::hint(
            ui,
            "Windows asks for your permission next. This also lets computers on your own \
             network reach OpenStage Audio through the Windows firewall.",
        );
        if self.before.is_some() {
            theme::hint(ui, "Your settings, names and setups stay as they are.");
        }
        if let Some(warning) = &self.warning {
            ui.add(egui::Label::new(RichText::new(warning).color(theme::WARN)).wrap());
        }
    }

    fn buttons(&mut self, ui: &mut Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), |ui| {
            let wide = |button: egui::Button<'static>| button.min_size(vec2(110.0, 34.0));
            match &self.state {
                State::Busy(_) => {
                    ui.spinner();
                }
                State::Done(_) => {
                    if !self.removing {
                        let open = ui.add(wide(theme::primary("Open the Controller")));
                        if open.clicked() {
                            match work::open_controller() {
                                Ok(()) => self.close(),
                                Err(err) => self.state = State::Failed(err.to_string()),
                            }
                        }
                    }
                    if ui.add(wide(theme::button("Close"))).clicked() {
                        self.close();
                    }
                }
                State::Ready | State::Failed(_) => {
                    let failed = matches!(self.state, State::Failed(_));
                    let text = match (&self.before, self.removing) {
                        _ if failed => "Try again",
                        (_, true) => "Remove",
                        (None, _) => "Install",
                        (Some(before), _) if before == VERSION => "Install again",
                        _ => "Update",
                    };
                    let can = self.removing || self.has_files.is_ok();
                    let button = if self.removing {
                        theme::danger(text)
                    } else {
                        theme::primary(text)
                    };
                    if ui.add_enabled(can, wide(button)).clicked() {
                        self.start();
                    }
                    if ui.add(wide(theme::button("Cancel"))).clicked() {
                        self.close();
                    }
                }
            }
        });
    }

    fn close(&self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl Screen for Setup {
    fn ui(&mut self, ui: &mut Ui) {
        let margin = Margin::symmetric(28, 24);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BACKGROUND).inner_margin(margin))
            .show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), egui::Sense::hover());
                theme::paint_sign(ui.painter(), rect);
                ui.add_space(6.0);
                theme::title(ui, &self.headline());
                ui.add_space(6.0);
                match &self.state {
                    State::Ready => self.ready(ui),
                    State::Busy(_) => {
                        ui.label("If Windows asks for permission, please say yes.");
                    }
                    State::Done(more) => {
                        let text = match (more, self.removing) {
                            (Some(more), _) => more,
                            (None, true) => "Everything was removed.",
                            (None, false) => {
                                "You find it in the start menu. Install it on your other \
                                 computers too, and then connect them in the Controller."
                            }
                        };
                        ui.add(egui::Label::new(text).wrap());
                    }
                    State::Failed(problem) => {
                        let text = RichText::new(problem).color(theme::WARN);
                        ui.add(egui::Label::new(text).wrap());
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                    self.buttons(ui);
                });
            });
    }

    fn show(&mut self, page: &str) -> Result<(), String> {
        match (page, &self.state) {
            ("install", State::Ready) => self.removing = false,
            ("remove", State::Ready) => self.removing = true,
            _ => return Err("there is only: install, remove".into()),
        }
        Ok(())
    }

    fn state(&self) -> Value {
        let (state, text) = match &self.state {
            State::Ready => ("ready", None),
            State::Busy(_) => ("busy", None),
            State::Done(more) => ("done", more.clone()),
            State::Failed(problem) => ("failed", Some(problem.clone())),
        };
        json!({
            "title": self.headline(),
            "state": state,
            "text": text,
            "installed": self.before,
            "version": VERSION,
        })
    }

    fn hide(&mut self, _: bool) {
        self.take_result();
    }

    fn leave(&mut self) -> Leaving {
        match self.state {
            State::Busy(_) => Leaving::No,
            _ => Leaving::Now,
        }
    }
}
