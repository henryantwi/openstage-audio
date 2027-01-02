//! Short messages in the corner, which go away by themselves.

use egui::{Align2, Color32, Id, RichText, Stroke, Ui, vec2};

use crate::theme;

const SHOW_SECONDS: f64 = 5.0;
/// People need more time to read what went wrong.
const SHOW_PROBLEM_SECONDS: f64 = 12.0;
const MOST: usize = 4;

struct Toast<U> {
    text: String,
    is_problem: bool,
    /// What takes it back.
    undo: Option<U>,
    until: Option<f64>,
}

/// `U` is what people get when they want to undo something.
pub struct Toasts<U> {
    toasts: Vec<Toast<U>>,
}

impl<U> Default for Toasts<U> {
    fn default() -> Self {
        Self { toasts: Vec::new() }
    }
}

impl<U> Toasts<U> {
    pub fn say(&mut self, result: Result<String, String>, undo: Option<U>) {
        let (text, is_problem) = match result {
            Ok(text) => (text, false),
            Err(text) => (text, true),
        };
        let same = self.toasts.iter().rposition(|toast| toast.text == text);
        if let Some(index) = same {
            if self.toasts[index].undo.is_none() {
                self.toasts.remove(index);
            } else if undo.is_none() {
                // It can still be taken back, and only in its turn.
                self.toasts[index].until = None;
                return;
            }
        }
        if self.toasts.len() >= MOST {
            self.toasts.remove(0);
        }
        self.toasts.push(Toast {
            text,
            is_problem,
            undo,
            until: None,
        });
    }

    /// The last thing that can be undone.
    pub fn take_undo(&mut self) -> Option<U> {
        let index = self.toasts.iter().rposition(|toast| toast.undo.is_some())?;
        self.toasts.remove(index).undo
    }

    /// Everything that can still be undone.
    pub fn undos(&mut self) -> impl Iterator<Item = &mut U> {
        let undos = self.toasts.iter_mut();
        undos.filter_map(|toast| toast.undo.as_mut())
    }

    pub fn texts(&self) -> Vec<&str> {
        self.toasts
            .iter()
            .map(|toast| toast.text.as_str())
            .collect()
    }

    /// Returns what somebody wants to undo.
    pub fn show(&mut self, ui: &Ui) -> Option<U> {
        let now = ui.input(|input| input.time);
        for toast in &mut self.toasts {
            let seconds = if toast.is_problem {
                SHOW_PROBLEM_SECONDS
            } else {
                SHOW_SECONDS
            };
            toast.until.get_or_insert(now + seconds);
        }
        self.toasts
            .retain(|toast| toast.until.is_some_and(|until| until > now));
        let mut wanted = None;
        let mut closed = None;
        egui::Area::new(Id::unique("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .show(ui.ctx(), |ui| {
                ui.set_width(380.0);
                for (index, toast) in self.toasts.iter_mut().enumerate() {
                    let color = if toast.is_problem {
                        theme::BAD
                    } else {
                        theme::GOOD
                    };
                    let frame = theme::card()
                        .fill(theme::RAISED)
                        .stroke(Stroke::new(1.0, color))
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .shadow(ui.visuals().popup_shadow);
                    frame.show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            theme::dot(ui, color);
                            let right = if toast.undo.is_some() { 110.0 } else { 44.0 };
                            let width = ui.available_width() - right;
                            ui.scope(|ui| {
                                ui.set_width(width);
                                let text = RichText::new(&toast.text).color(theme::TEXT);
                                ui.add(egui::Label::new(text).wrap());
                            });
                            if toast.undo.is_some() && ui.button("Undo").clicked() {
                                wanted = toast.undo.take();
                                closed = Some(index);
                            }
                            let close = egui::Button::new("\u{d7}").fill(Color32::TRANSPARENT);
                            let close = ui.add(close.stroke(Stroke::NONE));
                            if close.on_hover_text("Close this message").clicked() {
                                closed = Some(index);
                            }
                        });
                    });
                }
            });
        if let Some(index) = closed {
            self.toasts.remove(index);
        }
        wanted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_taken_back_in_their_turn() {
        let mut toasts = Toasts::default();
        let mut say = |text: &str, undo| {
            toasts.say(Ok(text.into()), undo);
            toasts.toasts.len()
        };
        say("patched", Some(1));
        say("patched", Some(2));
        assert_eq!(say("locked", None), 3);
        // Taking something back says the same as doing it.
        assert_eq!(say("patched", None), 3);
        assert_eq!(say("locked", None), 3);
        toasts.undos().for_each(|undo| *undo *= 10);
        assert_eq!(toasts.take_undo(), Some(20));
        toasts.say(Ok("patched".into()), None);
        assert_eq!(toasts.take_undo(), Some(10));
        assert_eq!(toasts.take_undo(), None);
        assert_eq!(toasts.texts(), ["locked"]);
    }
}
