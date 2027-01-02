//! OSA Controller: one page for each thing that people do with a system.

mod computers;
mod here;
mod log;
mod names;
mod patch;
mod problems;
mod setups;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, Context, Frame, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use osa_desk::programs::{PLAYER, SENDER};
use osa_desk::{Change, Destination, Id, Level, Source, View};
use osa_protocol::SILENT;
use serde_json::{Value, json};

use crate::engine::{Engine, Finished, Local, LocalWatch, Outcome, Tasks};
use crate::shell::{Leaving, Screen};
use crate::theme;
use crate::toast::Toasts;

pub use here::{delay_slider, names_of, sentence};

/// For how long to show a change that was made before the other computer confirms it.
const TRUST: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Patch,
    Names,
    Computers,
    Problems,
    Setups,
    Log,
    Here,
}

const PAGES: [(Page, &str, &str); 7] = [
    (Page::Patch, "patch", "Patch"),
    (Page::Names, "names", "Channel names"),
    (Page::Computers, "computers", "Computers"),
    (Page::Problems, "problems", "Problems"),
    (Page::Setups, "setups", "Saved setups"),
    (Page::Log, "log", "Log"),
    (Page::Here, "here", "This computer"),
];

/// A change on its way, which is shown as if it had worked.
struct Pending {
    ticket: u64,
    source: Option<Id>,
    patch: Vec<Option<u16>>,
    since: Instant,
    /// Whether it worked, so that only the view has to catch up.
    worked: bool,
}

/// What takes back a change.
struct Undo {
    change: Change,
    /// The revision of the destination that this brings back.
    before: u32,
}

/// Everything that the pages share.
struct Shared {
    engine: Engine,
    watch: LocalWatch,
    tasks: Tasks,
    view: Arc<View>,
    local: Arc<Local>,
    toasts: Toasts<Undo>,
    pending: HashMap<Id, Pending>,
    /// What takes back each change that is on its way.
    undo: HashMap<u64, Undo>,
    /// What is being taken back now, with the revision that this brings back.
    undoing: Option<(u64, u32)>,
    /// What to take back after that.
    undo_next: VecDeque<Undo>,
    /// Changes that need no message if they work.
    quiet: Vec<u64>,
}

pub struct Controller {
    page: Page,
    /// The page that was painted last.
    shown: Page,
    shared: Shared,
    patch: patch::PatchPage,
    names: names::NamesPage,
    computers: computers::ComputersPage,
    setups: setups::SetupsPage,
    log: log::LogPage,
    here: here::HerePage,
}

impl Shared {
    fn change(&mut self, change: Change) -> u64 {
        self.engine.change(change)
    }

    /// Changes what a destination plays, and shows that at once.
    fn connect(&mut self, to: &Destination, source: Option<Id>, patch: Vec<Option<u16>>) {
        let (before, before_patch) = self.connection(to);
        if (before, &before_patch) == (source, &patch) {
            return;
        }
        let straight = |patch: &[Option<u16>]| {
            let mut channels = patch.iter().enumerate();
            channels.all(|(channel, &from)| from == Some(channel as u16))
        };
        let numbers = |patch: &[Option<u16>]| -> Vec<u16> {
            if straight(patch) {
                return Vec::new();
            }
            patch.iter().map(|from| from.unwrap_or(SILENT)).collect()
        };
        let name_of = |id: Option<Id>| {
            let id = id?;
            let source = self.view.source(id).map(|source| source.name.clone());
            source.or(to.source_name.clone().filter(|_| to.source == Some(id)))
        };
        let change = |source: Option<Id>, patch: &[Option<u16>]| Change::Connect {
            destination: to.id,
            source,
            source_name: name_of(source),
            patch: if source.is_some() {
                numbers(patch)
            } else {
                Vec::new()
            },
            expected_revision: None,
        };
        let (change, undo) = (change(source, &patch), change(before, &before_patch));
        let ticket = self.change(change);
        self.can_undo(ticket, undo);
        let pending = Pending {
            ticket,
            source,
            patch,
            since: Instant::now(),
            worked: false,
        };
        self.pending.insert(to.id, pending);
    }

    /// Offers to take a change back once it has worked.
    fn can_undo(&mut self, ticket: u64, change: Change) {
        self.undo.insert(ticket, Undo { change, before: 0 });
    }

    /// Takes something back, one after another.
    fn take_back(&mut self, undo: Undo) {
        if self.undoing.is_some() {
            self.undo_next.push_back(undo);
        } else {
            let Undo { change, before } = undo;
            self.undoing = Some((self.change(change), before));
        }
    }

    /// Something was taken back. What was changed before that can be taken back next,
    /// although the destination has counted one more change.
    fn taken_back(&mut self, before: u32, finished: &Finished) {
        let Change::Connect { destination, .. } = &finished.change else {
            return;
        };
        let Some(now) = finished.revision else { return };
        for undo in self.toasts.undos().chain(&mut self.undo_next) {
            if let Change::Connect {
                destination: same,
                expected_revision,
                ..
            } = &mut undo.change
                && same == destination
                && *expected_revision == Some(before)
            {
                *expected_revision = Some(now);
            }
        }
    }

    /// What a destination plays, with changes that are still on their way.
    fn connection(&self, destination: &Destination) -> (Option<Id>, Vec<Option<u16>>) {
        match self.pending.get(&destination.id) {
            Some(pending) => (pending.source, pending.patch.clone()),
            None => (destination.source, destination.whole_patch()),
        }
    }

    /// Forgets changes that the view shows too, or that take suspiciously long.
    fn tidy(&mut self) {
        let view = &self.view;
        self.pending.retain(|&id, pending| {
            let shown = view.destination(id).is_some_and(|destination| {
                let same_patch = || destination.whole_patch() == pending.patch;
                destination.source == pending.source && (pending.source.is_none() || same_patch())
            });
            let old = pending.worked && pending.since.elapsed() > TRUST;
            !(pending.worked && shown || old)
        });
    }

    fn take_results(&mut self) {
        for finished in self.engine.finished() {
            self.watch.look_again();
            let mut undo = self.undo.remove(&finished.ticket);
            // Taking it back must not take back what somebody else has done since.
            if let Some(Undo { change, before }) = &mut undo
                && let Change::Connect {
                    expected_revision, ..
                } = change
                && let Some(now) = finished.revision
            {
                *expected_revision = Some(now);
                *before = now.wrapping_sub(1);
            }
            if let Some((_, before)) = self.undoing.take_if(|(t, _)| *t == finished.ticket) {
                self.taken_back(before, &finished);
                if let Some(next) = self.undo_next.pop_front() {
                    self.take_back(next);
                }
            }
            if let Change::Connect { destination, .. } = &finished.change
                && let Some(pending) = self.pending.get_mut(destination)
                && pending.ticket == finished.ticket
            {
                pending.worked = finished.result.is_ok();
                if finished.result.is_err() {
                    self.pending.remove(destination);
                }
            }
            let quiet = self
                .quiet
                .iter()
                .position(|&ticket| ticket == finished.ticket);
            if let Some(index) = quiet {
                self.quiet.swap_remove(index);
                if finished.result.is_ok() {
                    continue;
                }
            }
            let undo = undo.filter(|_| finished.result.is_ok());
            self.toasts.say(finished.result, undo);
        }
    }

    fn is_this(&self, device: u64) -> bool {
        self.view
            .computers
            .iter()
            .any(|c| c.device == device && c.this_one)
    }

    fn is_locked(&self, device: u64) -> bool {
        self.view
            .computers
            .iter()
            .any(|c| c.device == device && c.locked)
    }
}

impl Controller {
    pub fn new(ctx: &Context) -> osa_desk::Result<Self> {
        let engine = Engine::start(ctx)?;
        let watch = LocalWatch::start(ctx)?;
        Ok(Self {
            page: Page::Patch,
            shown: Page::Patch,
            shared: Shared {
                view: engine.view(),
                local: watch.get(),
                engine,
                watch,
                tasks: Tasks::new(ctx),
                toasts: Toasts::default(),
                pending: HashMap::new(),
                undo: HashMap::new(),
                undoing: None,
                undo_next: VecDeque::new(),
                quiet: Vec::new(),
            },
            patch: patch::PatchPage::default(),
            names: names::NamesPage::default(),
            computers: computers::ComputersPage::default(),
            setups: setups::SetupsPage::default(),
            log: log::LogPage::default(),
            here: here::HerePage::default(),
        })
    }

    fn take_results(&mut self) {
        self.shared.view = self.shared.engine.view();
        self.shared.local = self.shared.watch.get();
        self.shared.take_results();
        self.shared.tidy();
        for (name, outcome) in self.shared.tasks.finished() {
            self.shared.watch.look_again();
            match outcome {
                Outcome::Said(Ok(None)) => {}
                Outcome::Said(Ok(Some(text))) => self.shared.toasts.say(Ok(text), None),
                Outcome::Said(Err(problem)) => self.shared.toasts.say(Err(problem), None),
                Outcome::Devices(devices) => match name {
                    SENDER => self.here.inputs = Some(devices),
                    PLAYER => self.here.outputs = Some(devices),
                    _ => {}
                },
            }
        }
    }

    fn side(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
            theme::paint_sign(ui.painter(), rect);
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(RichText::new("OpenStage Audio").font(theme::strong(14.0)));
                ui.label(RichText::new("Controller").size(12.0).color(theme::FAINT));
            });
        });
        ui.add_space(18.0);
        let warnings = &self.shared.view.warnings;
        let count = warnings.iter().filter(|w| w.level > Level::Info).count();
        let worst = warnings
            .first()
            .map_or(Level::Info, |warning| warning.level);
        for (page, _, name) in PAGES {
            if page == Page::Here {
                ui.add_space(10.0);
            }
            let badge = match page {
                Page::Problems if count > 0 => Some((count, level_color(worst))),
                _ => None,
            };
            if nav(ui, name, self.page == page, badge).clicked() {
                self.page = page;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            self.me(ui);
        });
    }

    /// This computer's name and its lock.
    fn me(&mut self, ui: &mut Ui) {
        let local = Arc::clone(&self.shared.local);
        let Some(computer) = &local.computer else {
            return;
        };
        let size = vec2(ui.available_width(), 46.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let (what, tip) = if computer.locked {
            (
                "Locked",
                "Nobody can change this computer. Click to unlock it",
            )
        } else {
            (
                "Unlocked",
                "Click to lock this computer, so that nobody changes it by accident",
            )
        };
        let info = || {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("This computer: {what}"))
        };
        response.widget_info(info);
        let painter = ui.painter();
        if response.hovered() {
            painter.rect_filled(rect, 6.0, theme::CARD);
        }
        let color = if computer.locked {
            theme::WARN
        } else {
            theme::FAINT
        };
        theme::paint_lock(
            painter,
            pos2(rect.left() + 16.0, rect.center().y),
            computer.locked,
            color,
        );
        let text = Rect::from_min_max(pos2(rect.left() + 34.0, rect.top()), rect.max);
        let (top, bottom) = text.split_top_bottom_at_fraction(0.5);
        let name = theme::strong(13.5);
        theme::paint_text(
            painter,
            top.translate(vec2(0.0, 3.0)),
            &computer.name,
            name,
            theme::TEXT,
        );
        let small = theme::normal(12.0);
        theme::paint_text(
            painter,
            bottom.translate(vec2(0.0, -3.0)),
            what,
            small,
            theme::FAINT,
        );
        if response.on_hover_text(tip).clicked()
            && let Some(me) = self.shared.view.computers.iter().find(|c| c.this_one)
        {
            let change = Change::Lock {
                device: me.device,
                locked: !computer.locked,
            };
            self.shared.change(change);
        }
    }

    /// Somebody goes to another page, or closes the window.
    fn leave_page(&mut self) {
        self.names.leave(&mut self.shared);
        self.patch.leave();
        self.here.leave();
    }

    /// What to say if there is nothing to control yet. Returns whether that is so.
    fn not_ready(&mut self, ui: &mut Ui) -> bool {
        let view = Arc::clone(&self.shared.view);
        if let Some(problem) = &view.problem {
            theme::nothing(ui, "The network cannot be used", problem);
            return true;
        }
        if view.has_code {
            return false;
        }
        theme::nothing(
            ui,
            "This computer has no system code yet",
            "All computers of your system share a code, so that only they can hear and change \
             each other. Make one on your first computer, and enter it on the others.",
        );
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            if ui.add(theme::primary("Set up the system code")).clicked() {
                self.page = Page::Here;
            }
        });
        true
    }
}

fn level_color(level: Level) -> Color32 {
    match level {
        Level::Info => theme::ACCENT,
        Level::Warning => theme::WARN,
        Level::Error => theme::BAD,
    }
}

fn nav(ui: &mut Ui, text: &str, selected: bool, badge: Option<(usize, Color32)>) -> egui::Response {
    let size = vec2(ui.available_width(), 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, text));
    let painter = ui.painter();
    let color = if selected || response.hovered() {
        theme::TEXT
    } else {
        theme::SOFT
    };
    if selected {
        painter.rect_filled(rect, 6.0, theme::RAISED);
        let mark = Rect::from_min_size(rect.min + vec2(0.0, 9.0), vec2(3.0, 16.0));
        painter.rect_filled(mark, 1.5, theme::ACCENT);
    } else if response.hovered() {
        painter.rect_filled(rect, 6.0, theme::CARD);
    }
    if response.has_focus() {
        let line = Stroke::new(1.0, theme::ACCENT);
        painter.rect_stroke(rect, 6.0, line, egui::StrokeKind::Inside);
    }
    let font = if selected {
        theme::strong(14.0)
    } else {
        theme::normal(14.0)
    };
    let inside = Rect::from_min_max(rect.min + vec2(14.0, 0.0), rect.max);
    theme::paint_text(painter, inside, text, font, color);
    if let Some((count, color)) = badge {
        let text = count.to_string();
        let galley = painter.layout_no_wrap(text, theme::strong(11.5), theme::SIDE);
        let size = vec2((galley.size().x + 10.0).max(18.0), 18.0);
        let center = pos2(rect.right() - 10.0 - size.x / 2.0, rect.center().y);
        let pill = Rect::from_center_size(center, size);
        painter.rect_filled(pill, 9.0, color);
        painter.galley(center - galley.size() / 2.0, galley, theme::SIDE);
    }
    response
}

/// The name of a page, with room for buttons on the right.
fn header(ui: &mut Ui, title: &str, text: &str, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 360.0).max(200.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            theme::title(ui, title);
            theme::hint(ui, text);
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), buttons);
    });
    ui.add_space(12.0);
}

/// Such as `17 Kick`, where the first channel is 0.
fn channel_text(source: Option<&Source>, channel: u16) -> String {
    match source.and_then(|source| source.channel_name(channel)) {
        Some(name) => format!("{}  {name}", channel + 1),
        None => (channel + 1).to_string(),
    }
}

impl Screen for Controller {
    fn ui(&mut self, ui: &mut Ui) {
        self.take_results();
        egui::Panel::left("pages")
            .exact_size(208.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(theme::SIDE)
                    .inner_margin(Margin::same(12)),
            )
            .show(ui, |ui| self.side(ui));
        if self.page != self.shown {
            self.leave_page();
            self.shown = self.page;
        }
        let margin = Margin::symmetric(24, 20);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BACKGROUND).inner_margin(margin))
            .show(ui, |ui| {
                let needs_system = !matches!(self.page, Page::Here | Page::Log);
                if needs_system && self.not_ready(ui) {
                    return;
                }
                let shared = &mut self.shared;
                match self.page {
                    Page::Patch => self.patch.ui(ui, shared),
                    Page::Names => self.names.ui(ui, shared),
                    Page::Computers => self.computers.ui(ui, shared),
                    Page::Problems => problems::ui(ui, shared),
                    Page::Setups => self.setups.ui(ui, shared),
                    Page::Log => self.log.ui(ui, shared),
                    Page::Here => self.here.ui(ui, shared),
                }
            });
        let mut undo = self.shared.toasts.show(ui);
        let keys = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z);
        let typing = ui.memory(|memory| memory.focused().is_some());
        if !typing && ui.input_mut(|input| input.consume_shortcut(&keys)) {
            undo = self.shared.toasts.take_undo();
        }
        if let Some(undo) = undo {
            self.shared.take_back(undo);
        }
    }

    fn show(&mut self, page: &str) -> Result<(), String> {
        let found = PAGES.iter().find(|(_, name, _)| *name == page);
        let Some((page, ..)) = found else {
            let names = PAGES.map(|(_, name, _)| name).join(", ");
            return Err(format!("there is no page {page:?}. There is: {names}"));
        };
        self.page = *page;
        Ok(())
    }

    fn state(&self) -> Value {
        let page = PAGES.iter().find(|(page, ..)| *page == self.page);
        json!({
            "page": page.map(|(_, name, _)| name),
            "patch": self.patch.state(),
            "messages": self.shared.toasts.texts(),
            "changes_on_their_way": self.shared.engine.waiting(),
            "system": &*self.shared.view,
        })
    }

    fn hide(&mut self, hidden: bool) {
        self.shared.engine.hide(hidden);
    }

    fn leave(&mut self) -> Leaving {
        /// A computer that does not answer takes the longest.
        const PATIENCE: Duration = Duration::from_secs(10);
        self.leave_page();
        // Nothing else takes them while the window is minimized.
        self.take_results();
        if self.shared.engine.waiting() > 0 {
            Leaving::Soon(PATIENCE)
        } else {
            Leaving::Now
        }
    }
}
