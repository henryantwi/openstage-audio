//! A window that people can use, and programs of this computer too.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use egui::accesskit::{self, Action, Node, NodeId, Role, Toggled, TreeUpdate};
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, Ui, ViewportCommand, vec2};
use osa_desk::remote::{self, Act, Answer, Visit};
use serde_json::{Value, json};

use crate::theme;

/// What is inside a window.
pub trait Screen {
    fn ui(&mut self, ui: &mut Ui);
    /// Opens one of its pages. Returns their names if there is no such page.
    fn show(&mut self, page: &str) -> Result<(), String>;
    /// What it shows, for programs.
    fn state(&self) -> Value;
    /// Whether nobody can see it, so that it may be slower.
    fn hide(&mut self, hidden: bool);
    /// Somebody wants to close it.
    fn leave(&mut self) -> Leaving {
        Leaving::Now
    }
}

/// Whether a window can close.
pub enum Leaving {
    Now,
    /// It is finishing something, which should take no longer than this.
    Soon(Duration),
    /// People should ask again once it has done its work.
    No,
}

pub struct Options {
    /// As in `osa_desk::remote::WINDOWS`.
    pub name: &'static str,
    pub title: &'static str,
    pub size: [f32; 2],
    pub least: [f32; 2],
    /// Whether it opens with the size that it had the last time.
    pub remembers: bool,
}

/// Opens the window, or brings it to the front if it is open already.
pub fn run<S: Screen + 'static>(
    options: Options,
    make: impl FnOnce(&Context) -> osa_desk::Result<S> + 'static,
) -> std::process::ExitCode {
    use std::process::ExitCode;
    let show = Act::Show { page: None };
    if let Ok(Some(answer)) = remote::ask(options.name, show)
        && answer.ok
    {
        return ExitCode::SUCCESS;
    }
    let remembers = options.remembers;
    let place = Place::load(options.name).filter(|_| remembers);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(options.title)
        .with_app_id(format!("OpenStageAudio.{}", options.name))
        .with_icon(theme::icon())
        .with_min_inner_size(options.least)
        .with_inner_size(place.as_ref().map_or(options.size, |place| place.size));
    if place.as_ref().is_some_and(|place| place.maximized) {
        viewport = viewport.with_maximized(true);
    }
    // So that a window which starts maximized remembers its other size.
    let size = place.map(|place| place.size);
    let native = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    let (name, title) = (options.name, options.title);
    let result = eframe::run_native(
        title,
        native,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            cc.egui_ctx.enable_accesskit();
            let screen = make(&cc.egui_ctx)?;
            let wake = cc.egui_ctx.clone();
            // Without this, people can still use it.
            let visits = remote::serve(name, move || wake.request_repaint()).ok();
            Ok(Box::new(Window {
                name,
                remembers,
                screen,
                visits,
                nodes: Vec::new(),
                events: VecDeque::new(),
                after: Vec::new(),
                place: size.map(|size| Place {
                    size,
                    maximized: false,
                }),
                leaving: None,
                closers: Vec::new(),
            }))
        }),
    );
    remote::close(name);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tell(title, &format!("This window cannot be shown: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// Says something without a window of our own.
pub fn tell(title: &str, text: &str) {
    osa_live::journal::write(
        osa_live::journal::Severity::Error,
        "window-failed",
        text,
        Value::Null,
    );
    eprintln!("{title}: {text}");
    #[cfg(windows)]
    {
        // The only message that Windows shows without more code is one of a script.
        let script =
            "(New-Object -ComObject WScript.Shell).Popup($env:OSA_TEXT, 0, $env:OSA_TITLE, 16)";
        let _ = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
            .env("OSA_TEXT", text)
            .env("OSA_TITLE", title)
            .spawn();
    }
}

/// How big the window was the last time.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Place {
    size: [f32; 2],
    maximized: bool,
}

impl Place {
    fn path(name: &str) -> Option<PathBuf> {
        Some(osa_live::folder().ok()?.join(format!("window-{name}.json")))
    }

    fn load(name: &str) -> Option<Self> {
        let place: Self = serde_json::from_slice(&std::fs::read(Self::path(name)?).ok()?).ok()?;
        let fine = place
            .size
            .iter()
            .all(|side| (200.0..10_000.0).contains(side));
        fine.then_some(place)
    }

    fn save(&self, name: &str) {
        if let (Some(path), Ok(text)) = (Self::path(name), serde_json::to_vec(self)) {
            let _ = osa_live::write_file(&path, &text);
        }
    }
}

struct Window<S> {
    name: &'static str,
    remembers: bool,
    screen: S,
    visits: Option<Receiver<Visit>>,
    /// Everything on the screen, as programs for blind people get it.
    nodes: Vec<(NodeId, Node)>,
    /// What visitors do, one step per frame.
    events: VecDeque<Vec<Event>>,
    /// What to answer once those are done.
    after: Vec<(Sender<Answer>, Then)>,
    place: Option<Place>,
    /// Since when somebody wants to close it.
    leaving: Option<Instant>,
    /// Who waits for that.
    closers: Vec<Sender<Answer>>,
}

enum Then {
    Say(Answer),
    State,
    Screenshot(PathBuf),
}

impl<S: Screen> Window<S> {
    fn visit(&mut self, ctx: &Context, visit: Visit) {
        let Visit { act, answer } = visit;
        let then = match act {
            Act::Show { page } => {
                // Somebody wants it, so it stays, even if it was about to close.
                self.leaving = None;
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                for closer in self.closers.drain(..) {
                    let _ = closer.send(Answer::bad("Somebody has opened it again"));
                }
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                let result = page.map_or(Ok(()), |page| self.screen.show(&page));
                Then::Say(match result {
                    Ok(()) => Answer::good("The window is open"),
                    Err(problem) => Answer::bad(problem),
                })
            }
            Act::State => Then::State,
            Act::Screenshot { path } => Then::Screenshot(path),
            Act::Click { text } => match self.find(&text) {
                Ok((id, name, action)) => {
                    let request = accesskit::ActionRequest {
                        action,
                        target_tree: accesskit::TreeId::ROOT,
                        target_node: id,
                        data: None,
                    };
                    self.events
                        .push_back(vec![Event::AccessKitActionRequest(request)]);
                    Then::Say(Answer::good(format!("Clicked on {name}")))
                }
                Err(problem) => Then::Say(Answer::bad(problem)),
            },
            Act::ClickAt { x, y } => {
                let pos = Pos2::new(x, y);
                let press = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                self.events.push_back(vec![Event::PointerMoved(pos)]);
                self.events.push_back(vec![press(true)]);
                self.events.push_back(vec![press(false)]);
                Then::Say(Answer::good("Clicked"))
            }
            Act::Type { text } => {
                self.events.push_back(vec![Event::Text(text)]);
                Then::Say(Answer::good("Typed"))
            }
            Act::Key { key } => {
                let (modifiers, name) = match key.split_once('+') {
                    Some(("Ctrl", name)) => (Modifiers::COMMAND | Modifiers::CTRL, name),
                    Some(("Shift", name)) => (Modifiers::SHIFT, name),
                    _ => (Modifiers::NONE, key.as_str()),
                };
                match Key::from_name(name) {
                    Some(key) => {
                        for pressed in [true, false] {
                            self.events.push_back(vec![Event::Key {
                                key,
                                physical_key: None,
                                pressed,
                                repeat: false,
                                modifiers,
                            }]);
                        }
                        Then::Say(Answer::good("Pressed"))
                    }
                    None => Then::Say(Answer::bad(format!("there is no key {key:?}"))),
                }
            }
            Act::Scroll { x, y } => {
                let scroll = Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-x, -y),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                };
                self.events.push_back(vec![scroll]);
                // It scrolls smoothly, which takes a few frames.
                self.events.extend(std::iter::repeat_n(Vec::new(), 12));
                Then::Say(Answer::good("Scrolled"))
            }
            Act::Size { width, height } => {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(width, height)));
                Then::Say(Answer::good("Changed its size"))
            }
            Act::Close => {
                if matches!(self.screen.leave(), Leaving::No) {
                    let text = "It is working now. Close it once it is done";
                    let _ = answer.send(Answer::bad(text));
                } else {
                    self.leaving.get_or_insert_with(Instant::now);
                    self.closers.push(answer);
                }
                return;
            }
        };
        // One more frame, so that the next state shows what this has changed.
        self.events.push_back(Vec::new());
        self.events.push_back(Vec::new());
        self.after.push((answer, then));
    }

    /// Something to click on, by its text.
    fn find(&self, text: &str) -> Result<(NodeId, String, Action), String> {
        let wanted = text.to_lowercase();
        let usable = self.nodes.iter().filter_map(|(id, node)| {
            let action = if matches!(node.role(), Role::TextInput | Role::MultilineTextInput) {
                Action::Focus
            } else {
                Action::Click
            };
            let can = node.supports_action(action) && !node.is_disabled();
            can.then(|| (*id, text_of(node), action))
        });
        let usable: Vec<_> = usable.filter(|(_, text, _)| !text.is_empty()).collect();
        let exact = |(_, text, _): &&(_, String, _)| text.to_lowercase() == wanted;
        let part = |(_, text, _): &&(_, String, _)| text.to_lowercase().contains(&wanted);
        let found = usable
            .iter()
            .find(exact)
            .or_else(|| usable.iter().find(part));
        found.cloned().ok_or_else(|| {
            let names: Vec<_> = usable.into_iter().map(|(_, text, _)| text).collect();
            format!(
                "there is nothing called {text:?} to click on. There is: {}",
                names.join(", ")
            )
        })
    }

    fn state(&self, ctx: &Context) -> Value {
        let size = ctx.content_rect().size();
        let things = self.nodes.iter().filter_map(|(_, node)| describe(node));
        json!({
            "window": self.name,
            "width": size.x,
            "height": size.y,
            "content": self.screen.state(),
            "on_screen": things.collect::<Vec<_>>(),
        })
    }

    /// Answers those whose wishes are done.
    fn finish(&mut self, ctx: &Context) {
        if !self.events.is_empty() {
            return;
        }
        for (answer, then) in std::mem::take(&mut self.after) {
            let reply = match then {
                Then::Say(reply) => reply,
                Then::State => Answer {
                    data: self.state(ctx),
                    ..Answer::good("")
                },
                Then::Screenshot(path) => {
                    ctx.request_screenshot(move |image| {
                        let _ = answer.send(match save(&image, &path) {
                            Ok(()) => Answer::good(format!("Saved {}", path.display())),
                            Err(err) => Answer::bad(format!("the picture cannot be saved: {err}")),
                        });
                    });
                    continue;
                }
            };
            let _ = answer.send(reply);
        }
    }
}

fn save(image: &egui::ColorImage, path: &std::path::Path) -> image::ImageResult<()> {
    let pixels = image.pixels().iter().flat_map(|pixel| {
        let [r, g, b, _] = pixel.to_array();
        [r, g, b]
    });
    let [width, height] = image.resolution().map(|side| side as u32);
    let pixels: Vec<u8> = pixels.collect();
    let format = image::ExtendedColorType::Rgb8;
    image::save_buffer(path, &pixels, width, height, format)
}

fn text_of(node: &Node) -> String {
    // A list to choose from is known by what was chosen.
    let chosen = node.value().filter(|_| node.role() == Role::ComboBox);
    let text = node
        .label()
        .or(node.placeholder())
        .or(chosen)
        .unwrap_or_default();
    text.trim().to_owned()
}

/// What a program should know about something on the screen.
fn describe(node: &Node) -> Option<Value> {
    let text = text_of(node);
    let value = node
        .value()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if text.is_empty() && value.is_none() || matches!(node.role(), Role::TextRun) {
        return None;
    }
    let mut thing = json!({"what": format!("{:?}", node.role())});
    if !text.is_empty() {
        thing["text"] = text.into();
    }
    if let Some(value) = value {
        thing["value"] = value.into();
    }
    if let Some(value) = node.numeric_value() {
        thing["number"] = value.into();
    }
    if let Some(toggled) = node.toggled() {
        thing["on"] = (toggled == Toggled::True).into();
    }
    if node.is_disabled() {
        thing["disabled"] = true.into();
    }
    if let Some(bounds) = node.bounds() {
        let center = [(bounds.x0 + bounds.x1) / 2.0, (bounds.y0 + bounds.y1) / 2.0];
        thing["at"] = json!(center.map(f64::round));
    }
    Some(thing)
}

impl<S: Screen> Window<S> {
    /// Closes the window once nothing is half done.
    fn close_in_time(&mut self, ctx: &Context) {
        let asked = ctx.input(|input| input.viewport().close_requested());
        if !asked && self.leaving.is_none() {
            return;
        }
        let since = *self.leaving.get_or_insert_with(Instant::now);
        let wait = match self.screen.leave() {
            Leaving::Now => false,
            Leaving::Soon(patience) => since.elapsed() < patience,
            Leaving::No => {
                self.leaving = None;
                true
            }
        };
        if wait {
            if asked {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        } else {
            if !asked {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            for closer in self.closers.drain(..) {
                let _ = closer.send(Answer::good("Closed"));
            }
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

impl<S: Screen> eframe::App for Window<S> {
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        let visits: Vec<_> = self.visits.iter().flat_map(Receiver::try_iter).collect();
        let stays = visits.iter().any(|v| matches!(v.act, Act::Show { .. }));
        for visit in visits {
            self.visit(ctx, visit);
        }
        if !stays {
            self.close_in_time(ctx);
        }
        let (size, maximized, minimized) = ctx.input(|input| {
            let window = input.viewport();
            (
                window.inner_rect.map(|rect| rect.size()),
                window.maximized.unwrap_or(false),
                window.minimized.unwrap_or(false),
            )
        });
        self.screen.hide(minimized);
        if minimized {
            // Nothing is painted, so steps do not happen one after another either.
            self.events.clear();
            self.finish(ctx);
        } else if let Some(size) = size.filter(|size| size.x > 1.0) {
            let before = self.place.take();
            let size = match before {
                // The size to go back to when it is not maximized any more.
                Some(before) if maximized => before.size,
                _ => size.into(),
            };
            self.place = Some(Place { size, maximized });
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.screen.ui(ui);
        let ctx = ui.ctx().clone();
        if self.events.is_empty() {
            self.finish(&ctx);
        }
        if !(self.events.is_empty() && self.after.is_empty()) {
            ctx.request_repaint();
        }
    }

    fn raw_input_hook(&mut self, _: &Context, input: &mut egui::RawInput) {
        if let Some(events) = self.events.pop_front() {
            input.events.extend(events);
        }
    }

    fn output_hook(&mut self, _: &Context, output: &mut egui::FullOutput) {
        if let Some(TreeUpdate { nodes, .. }) = &output.platform_output.accesskit_update {
            self.nodes.clone_from(nodes);
            // As people read: from the top to the bottom, and then from the left.
            self.nodes.sort_by_key(|(_, node)| {
                let bounds = node.bounds().unwrap_or_default();
                ((bounds.y0 + bounds.y1) as i64 / 2, bounds.x0 as i64)
            });
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(place) = self.place.as_ref().filter(|_| self.remembers) {
            place.save(self.name);
        }
        // A click can close the window before anybody heard that it worked.
        let mut answered = false;
        for (answer, then) in self.after.drain(..) {
            if let Then::Say(reply) = then {
                answered |= answer.send(reply).is_ok();
            }
        }
        if answered {
            // The answers leave on another thread, which ends with the program.
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
