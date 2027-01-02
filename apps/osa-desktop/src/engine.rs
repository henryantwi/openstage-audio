//! What goes on behind a window. Everything that can take a while happens in threads of
//! its own, so that the window never hangs.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;
use osa_control::Adapter;
use osa_desk::firewall::{self, Verdict};
use osa_desk::programs::{self, Device, PLAYER, SENDER, Sending};
use osa_desk::{Change, Director, Result, View};
use osa_live::report::{Report, running};
use osa_live::settings::{Settings, Speakers};
use osa_live::{Computer, adapters, load_code};

/// How often to ask every program how it is doing, in seconds.
const PACE: f64 = 0.25;
/// The same while nobody looks.
const HIDDEN_PACE: f64 = 2.0;
const TICK: Duration = Duration::from_millis(10);
const SHOW_EVERY: Duration = Duration::from_millis(250);

/// Something that one thread writes and others read.
struct Board<T>(Mutex<Arc<T>>);

impl<T> Board<T> {
    fn new(value: T) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Arc::new(value))))
    }

    fn get(&self) -> Arc<T> {
        Arc::clone(&self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn set(&self, value: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(value);
    }
}

enum Command {
    Change(u64, Change),
    Forget(u64),
    Hide(bool),
}

/// A change that was carried out, or not.
pub struct Finished {
    pub ticket: u64,
    pub change: Change,
    pub result: std::result::Result<String, String>,
    /// As in `osa_desk::Done`.
    pub revision: Option<u32>,
}

/// Looks at the whole system, and changes it.
pub struct Engine {
    commands: Sender<Command>,
    view: Arc<Board<View>>,
    finished: Receiver<Finished>,
    tickets: u64,
    /// How many changes are not finished yet.
    waiting: usize,
    hidden: bool,
}

impl Engine {
    pub fn start(ctx: &Context) -> Result<Self> {
        let (commands, orders) = channel();
        let (done, finished) = channel();
        let view = Board::new(View {
            has_code: true,
            ..View::default()
        });
        let (board, ctx) = (Arc::clone(&view), ctx.clone());
        std::thread::Builder::new()
            .name("osa engine".into())
            .spawn(move || work(&orders, &done, &board, &ctx))?;
        Ok(Self {
            commands,
            view,
            finished,
            tickets: 0,
            waiting: 0,
            hidden: false,
        })
    }

    pub fn view(&self) -> Arc<View> {
        self.view.get()
    }

    /// Returns a number that the result will have too.
    pub fn change(&mut self, change: Change) -> u64 {
        self.tickets += 1;
        self.waiting += 1;
        let _ = self.commands.send(Command::Change(self.tickets, change));
        self.tickets
    }

    pub fn finished(&mut self) -> Vec<Finished> {
        let finished: Vec<_> = self.finished.try_iter().collect();
        self.waiting -= finished.len();
        finished
    }

    /// How many changes are still on their way.
    pub fn waiting(&self) -> usize {
        self.waiting
    }

    pub fn forget(&self, device: u64) {
        let _ = self.commands.send(Command::Forget(device));
    }

    pub fn hide(&mut self, hidden: bool) {
        if self.hidden != hidden {
            self.hidden = hidden;
            let _ = self.commands.send(Command::Hide(hidden));
        }
    }
}

fn work(orders: &Receiver<Command>, done: &Sender<Finished>, board: &Board<View>, ctx: &Context) {
    let mut director = loop {
        match Director::open(PACE) {
            Ok(director) => break director,
            Err(err) => {
                let problem = Some(format!("This computer's files cannot be read: {err}"));
                board.set(View {
                    problem,
                    ..View::default()
                });
                ctx.request_repaint();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    };
    let mut tickets = Vec::new();
    let mut shown: Option<Instant> = None;
    let mut every = SHOW_EVERY;
    loop {
        loop {
            match orders.try_recv() {
                Ok(Command::Change(ticket, change)) => {
                    tickets.push((director.give(change), ticket));
                }
                Ok(Command::Forget(device)) => director.forget(device),
                Ok(Command::Hide(hidden)) => {
                    director.set_pace(if hidden { HIDDEN_PACE } else { PACE });
                    every = if hidden { SHOW_EVERY * 8 } else { SHOW_EVERY };
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        director.step();
        let results = director.take_done();
        let changed = !results.is_empty();
        if changed || shown.is_none_or(|shown| shown.elapsed() >= every) {
            shown = Some(Instant::now());
            board.set(director.view());
            ctx.request_repaint();
        }
        for result in results {
            let Some(at) = tickets.iter().position(|ticket| ticket.0 == result.number) else {
                continue;
            };
            let _ = done.send(Finished {
                ticket: tickets.swap_remove(at).1,
                change: result.change,
                result: result.result,
                revision: result.revision,
            });
        }
        std::thread::sleep(TICK);
    }
}

/// How this computer is doing.
#[derive(Default)]
pub struct Local {
    pub computer: Option<Computer>,
    /// Whether anybody has looked yet.
    pub ready: bool,
    pub code: Option<String>,
    /// Why the system code cannot be read.
    pub code_problem: Option<String>,
    /// Where the virtual sound card is, if it is installed.
    pub driver: Option<PathBuf>,
    pub sound_card: Option<Report>,
    pub sender: Option<Report>,
    pub player: Option<Report>,
    /// Whether those programs are on this computer at all.
    pub has_sender: bool,
    pub has_player: bool,
    pub sender_starts: bool,
    pub player_starts: bool,
    pub settings: Option<std::result::Result<Settings, String>>,
    /// None if they cannot be read, and then nothing may replace them.
    pub speakers: Option<Speakers>,
    pub sending: Option<Sending>,
    pub adapters: Vec<Adapter>,
    pub firewall: Verdict,
}

/// Looks at the files and programs of this computer, again and again.
pub struct LocalWatch {
    board: Arc<Board<Local>>,
    wake: Sender<()>,
}

const LOOK_EVERY: Duration = Duration::from_millis(500);
/// These take longer, and change less often.
const SLOW_EVERY: Duration = Duration::from_secs(10);

impl LocalWatch {
    pub fn start(ctx: &Context) -> Result<Self> {
        let board = Board::new(Local::default());
        let (wake, woken) = channel();
        let (shared, ctx) = (Arc::clone(&board), ctx.clone());
        std::thread::Builder::new()
            .name("osa local".into())
            .spawn(move || {
                let mut slow: Option<(Instant, Vec<Adapter>, Verdict)> = None;
                loop {
                    if slow
                        .as_ref()
                        .is_none_or(|slow| slow.0.elapsed() > SLOW_EVERY)
                    {
                        slow = Some((Instant::now(), adapters(), firewall::check()));
                    }
                    let (_, adapters, firewall) = slow.as_ref().expect("it was just set");
                    shared.set(look(adapters.clone(), firewall.clone()));
                    ctx.request_repaint();
                    match woken.recv_timeout(LOOK_EVERY) {
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                        _ => while woken.try_recv().is_ok() {},
                    }
                }
            })?;
        Ok(Self { board, wake })
    }

    pub fn get(&self) -> Arc<Local> {
        self.board.get()
    }

    /// Looks again now, because something has changed.
    pub fn look_again(&self) {
        let _ = self.wake.send(());
    }
}

fn look(adapters: Vec<Adapter>, firewall: Verdict) -> Local {
    let (code, code_problem) = match load_code() {
        Ok(code) => (code.map(|code| code.to_string()), None),
        Err(err) => (None, Some(err.to_string())),
    };
    Local {
        computer: Computer::load().ok(),
        ready: true,
        code,
        code_problem,
        driver: programs::driver(),
        sound_card: running("driver"),
        sender: running(SENDER),
        player: running(PLAYER),
        has_sender: programs::path_of(SENDER).is_ok(),
        has_player: programs::path_of(PLAYER).is_ok(),
        sender_starts: programs::starts_with_windows(SENDER),
        player_starts: programs::starts_with_windows(PLAYER),
        settings: Some(Settings::load()),
        speakers: Speakers::load().ok(),
        sending: Sending::load(),
        adapters,
        firewall,
    }
}

/// Things to do that take a while, such as starting a program.
pub struct Tasks {
    ctx: Context,
    results: (Sender<TaskResult>, Receiver<TaskResult>),
    busy: HashSet<&'static str>,
}

/// How a task ended.
type TaskResult = (&'static str, Outcome);

pub enum Outcome {
    /// Something to tell people, if anything.
    Said(std::result::Result<Option<String>, String>),
    Devices(std::result::Result<Vec<Device>, String>),
}

impl Tasks {
    pub fn new(ctx: &Context) -> Self {
        Self {
            ctx: ctx.clone(),
            results: channel(),
            busy: HashSet::new(),
        }
    }

    pub fn is_busy(&self, name: &str) -> bool {
        self.busy.contains(name)
    }

    fn spawn(&mut self, name: &'static str, work: impl FnOnce() -> Outcome + Send + 'static) {
        if !self.busy.insert(name) {
            return; // once is enough
        }
        let (results, ctx) = (self.results.0.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = results.send((name, work()));
            ctx.request_repaint();
        });
    }

    /// Does something, and then says what came of it.
    pub fn run(
        &mut self,
        name: &'static str,
        work: impl FnOnce() -> Result<Option<String>> + Send + 'static,
    ) {
        self.spawn(name, move || {
            Outcome::Said(work().map_err(|err| err.to_string()))
        });
    }

    /// Finds the devices that a program can use.
    pub fn find_devices(&mut self, program: &'static str) {
        self.spawn(program, move || {
            Outcome::Devices(programs::devices(program).map_err(|err| err.to_string()))
        });
    }

    pub fn finished(&mut self) -> Vec<(&'static str, Outcome)> {
        let results: Vec<_> = self.results.1.try_iter().collect();
        for (name, _) in &results {
            self.busy.remove(name);
        }
        results
    }
}
