//! What is wrong, and what to do about it.

use egui::{RichText, ScrollArea, Stroke, Ui};

use osa_desk::Destination;

use super::{Shared, header, level_color};
use crate::theme;

pub fn ui(ui: &mut Ui, shared: &mut Shared) {
    header(
        ui,
        "Problems",
        "What needs a look right now. The page Log tells what happened earlier.",
        |_| {},
    );
    let warnings = &shared.view.warnings;
    if warnings.is_empty() {
        let plays = |destination: &Destination| destination.is_playing();
        let (title, text) = if shared.view.destinations.iter().any(plays) {
            ("Everything works", "Nothing needs your attention.")
        } else {
            (
                "No problems",
                "Nothing plays yet though. The page Patch connects what plays.",
            )
        };
        theme::nothing(ui, title, text);
        return;
    }
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for warning in warnings {
            let color = level_color(warning.level);
            let frame = theme::card().stroke(Stroke::new(1.0, color.gamma_multiply(0.45)));
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    theme::dot(ui, color);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let text = RichText::new(format!("{}.", warning.text));
                        ui.add(egui::Label::new(text.font(theme::strong(14.0))).wrap());
                        if !warning.advice.is_empty() {
                            theme::hint(ui, format!("{}.", warning.advice));
                        }
                    });
                });
            });
        }
    });
}
