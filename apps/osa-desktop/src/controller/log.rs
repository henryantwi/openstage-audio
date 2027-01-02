//! What happened on this computer, in plain words.

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate, TimeDelta};
use egui::{Rect, RichText, ScrollArea, Sense, TextEdit, Ui, pos2, vec2};
use osa_live::journal::{self, Entry, Follower, Severity, name_of};

use super::{Shared, header};
use crate::theme;

const LOOK_EVERY: Duration = Duration::from_millis(1000);
/// How far back this goes. Older events are in the files.
const DAYS: i64 = 2;
const MOST: usize = 20_000;
const ROW: f32 = 24.0;

#[derive(Default)]
pub struct LogPage {
    follower: Option<Follower>,
    looked: Option<Instant>,
    entries: VecDeque<Entry>,
    only_problems: bool,
    program: Option<String>,
    search: String,
}

impl LogPage {
    fn look(&mut self) {
        if self
            .looked
            .is_some_and(|looked| looked.elapsed() < LOOK_EVERY)
        {
            return;
        }
        self.looked = Some(Instant::now());
        let since = Local::now() - TimeDelta::days(DAYS);
        let follower = self.follower.get_or_insert_with(|| Follower::new(since));
        self.entries.extend(follower.read().unwrap_or_default());
        while self.entries.len() > MOST {
            self.entries.pop_front();
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        self.look();
        ui.ctx().request_repaint_after(LOOK_EVERY);
        header(
            ui,
            "Log",
            "What happened on this computer. Each computer keeps its own log, for 30 days.",
            |ui| {
                if ui.button("Open the folder").clicked()
                    && let Ok(folder) = journal::folder()
                {
                    let opened = open_folder(&folder);
                    if let Err(err) = opened {
                        let problem = format!("The folder cannot be opened: {err}");
                        shared.toasts.say(Err(problem), None);
                    }
                }
            },
        );
        ui.horizontal(|ui| {
            for (only, text) in [(false, "Everything"), (true, "Problems")] {
                let button = egui::Button::selectable(self.only_problems == only, text);
                if ui.add(button).clicked() {
                    self.only_problems = only;
                }
            }
            let programs: BTreeSet<_> = self.entries.iter().map(|e| e.program.clone()).collect();
            let text = self.program.as_deref().map_or("All programs", name_of);
            egui::ComboBox::from_id_salt("program")
                .width(170.0)
                .selected_text(text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.program, None, "All programs");
                    for program in programs {
                        let text = name_of(&program).to_owned();
                        ui.selectable_value(&mut self.program, Some(program), text);
                    }
                });
            let search = TextEdit::singleline(&mut self.search)
                .id_salt("search")
                .hint_text("Search")
                .desired_width(220.0);
            ui.add(search);
        });
        ui.add_space(4.0);
        let search = self.search.trim().to_lowercase();
        let wanted = |entry: &&Entry| {
            (!self.only_problems || entry.level > Severity::Info)
                && self
                    .program
                    .as_ref()
                    .is_none_or(|program| entry.program == *program)
                && (search.is_empty() || entry.message.to_lowercase().contains(&search))
        };
        // The newest first, with a line between days.
        let mut rows = Vec::new();
        let mut day = None;
        for entry in self.entries.iter().rev().filter(wanted) {
            let date = entry.time.date_naive();
            if day != Some(date) {
                day = Some(date);
                rows.push(Row::Day(date));
            }
            rows.push(Row::Entry(entry));
        }
        if rows.is_empty() {
            theme::nothing(
                ui,
                "Nothing to show",
                "Nothing like this has happened lately.",
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, ROW, rows.len(), |ui, range| {
                for row in &rows[range] {
                    row.ui(ui);
                }
            });
    }
}

enum Row<'a> {
    Day(NaiveDate),
    Entry(&'a Entry),
}

impl Row<'_> {
    fn ui(&self, ui: &mut Ui) {
        let size = vec2(ui.available_width(), ROW);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let painter = ui.painter();
        let entry = match self {
            Self::Entry(entry) => entry,
            Self::Day(day) => {
                let today = Local::now().date_naive();
                let text = match (today - *day).num_days() {
                    0 => "Today".to_owned(),
                    1 => "Yesterday".to_owned(),
                    _ => day.format("%A, %e %B").to_string(),
                };
                theme::paint_text(painter, rect, &text, theme::strong(13.0), theme::SOFT);
                return;
            }
        };
        let info = || {
            let text = format!("{} {}", entry.time.format("%H:%M:%S"), entry.message);
            egui::WidgetInfo::labeled(egui::Role::ListItem, true, text)
        };
        response.widget_info(info);
        if response.hovered() {
            painter.rect_filled(rect, 4.0, theme::CARD);
        }
        let part = |from: f32, to: f32| {
            Rect::from_min_max(
                pos2(rect.left() + from, rect.top()),
                pos2(to, rect.bottom()),
            )
        };
        let time = entry.time.format("%H:%M:%S").to_string();
        let small = theme::normal(12.5);
        theme::paint_text(
            painter,
            part(4.0, rect.left() + 64.0),
            &time,
            small.clone(),
            theme::FAINT,
        );
        let (color, text) = match entry.level {
            Severity::Info => (theme::LINE, theme::TEXT),
            Severity::Warning => (theme::WARN, theme::WARN),
            Severity::Error => (theme::BAD, theme::BAD),
        };
        painter.circle_filled(pos2(rect.left() + 74.0, rect.center().y), 3.5, color);
        let program = name_of(&entry.program);
        theme::paint_text(
            painter,
            part(88.0, rect.left() + 214.0),
            program,
            small,
            theme::SOFT,
        );
        let message = entry.message.replace('\n', " ");
        theme::paint_text(
            painter,
            part(220.0, rect.right()),
            &message,
            theme::normal(13.5),
            text,
        );
        response.on_hover_ui(|ui| {
            ui.set_max_width(520.0);
            ui.label(&entry.message);
            if !entry.data.is_null() {
                let data = serde_json::to_string_pretty(&entry.data).unwrap_or_default();
                ui.label(
                    RichText::new(data)
                        .monospace()
                        .size(12.0)
                        .color(theme::SOFT),
                );
            }
        });
    }
}

fn open_folder(folder: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let program = if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program).arg(folder).spawn()?;
    Ok(())
}
