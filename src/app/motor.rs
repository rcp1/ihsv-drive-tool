// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Motor on and off, and the active alarms.

use super::{App, Link, theme};
use crate::model::Alarm;
use crate::worker::Command;
use eframe::egui::{self, RichText};

/// What waits for a yes, because the motor may get power by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    SwitchOn,
    ClearAlarms,
}

/// One active alarm: its name, and JMC's explanation if there is one.
struct Active<'a> {
    name: String,
    about: Option<&'a Alarm>,
}

impl App {
    /// Only this drive was recorded. On others the same registers might do
    /// something else.
    pub(super) fn can_switch(&self) -> bool {
        self.settings.drive.starts_with("513 V6") && self.wrong_type().is_none()
    }

    fn active_alarms(&self) -> Vec<Active<'_>> {
        let mut out: Vec<Active> = Vec::new();
        for (register, bit) in self.drive_state.iter().flat_map(|s| s.active()) {
            let code = self.alarm_bits.get(&(register, bit));
            let about = code.and_then(|c| self.alarms.iter().find(|a| a.code == *c));
            let name = match (code, about) {
                (_, Some(a)) => format!("{}   {}", a.code, a.title),
                (Some(code), None) => code.clone(),
                (None, None) => format!("Unknown alarm (register {register}, bit {bit})"),
            };
            // Some alarms have more than one bit.
            if !out.iter().any(|a| a.name == name) {
                out.push(Active { name, about });
            }
        }
        out
    }

    pub(super) fn motor_button(&mut self, ui: &mut egui::Ui) {
        if self.shared.link != Link::Up || !self.can_switch() {
            return;
        }
        ui.separator();
        // Always there, even if the state is unknown.
        if ui
            .button("Switch motor off")
            .on_hover_text(
                "The motor loses its holding force: a vertical axis can drop.\n\
                 This does not replace the emergency stop.",
            )
            .clicked()
        {
            self.ask = None;
            self.shared.send(Command::Motor(false));
        }
        let off = self.drive_state.and_then(|s| s.motor_on()) == Some(false);
        if ui
            .add_enabled(off, egui::Button::new("Switch motor on"))
            .on_disabled_hover_text("Only while the motor is switched off")
            .clicked()
        {
            self.ask = Some(Ask::SwitchOn);
        }
    }

    pub(super) fn motor_status(&self, ui: &mut egui::Ui) {
        if self.shared.link != Link::Up || !self.can_switch() {
            return;
        }
        ui.separator();
        match self.drive_state.map(|s| s.motor_on()) {
            Some(Some(true)) => ui.colored_label(theme::good(), "Motor on"),
            Some(Some(false)) => ui.colored_label(theme::warn(), "Motor off"),
            _ => ui.weak("Motor state unknown"),
        };
        let active = self.active_alarms();
        if let Some(first) = active.first() {
            let more = match active.len() {
                1 => String::new(),
                n => format!("  (+{})", n - 1),
            };
            let text = format!("Alarm {}{more}", first.name);
            ui.label(RichText::new(text).color(theme::bad()).strong());
        }
    }

    /// The top of the alarm view.
    pub(super) fn active_alarm_list(&mut self, ui: &mut egui::Ui) {
        if self.shared.link != Link::Up {
            ui.weak("Connect to see active alarms.");
        } else if !self.can_switch() {
            ui.weak("Active alarms are only shown for the iHSV with V6 firmware.");
        } else if self.drive_state.is_none() {
            ui.weak("The drive does not tell its alarms.");
        } else {
            let mut clear = false;
            let active = self.active_alarms();
            if active.is_empty() {
                ui.colored_label(theme::good(), "No active alarm");
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Active now").strong());
                    clear = ui.button("Clear alarms").clicked();
                });
                egui::ScrollArea::vertical()
                    .id_salt("active")
                    .max_height(ui.available_height() / 2.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for a in &active {
                            ui.label(RichText::new(&a.name).color(theme::bad()).strong());
                            if let Some(about) = a.about {
                                explain(ui, about);
                            }
                            ui.add_space(6.0);
                        }
                    });
            }
            if clear {
                self.ask = Some(Ask::ClearAlarms);
            }
        }
        ui.separator();
    }

    pub(super) fn ask_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.ask else { return };
        if self.shared.link != Link::Up {
            self.ask = None;
            return;
        }
        let (title, yes, command) = match ask {
            Ask::SwitchOn => ("Switch the motor on?", "Switch on", Command::Motor(true)),
            Ask::ClearAlarms => ("Clear the alarms?", "Clear", Command::ClearAlarms),
        };
        let (mut go, mut close) = (false, false);
        let response = egui::Modal::new(egui::Id::unique("motor")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading(title);
            ui.add_space(4.0);
            ui.colored_label(
                theme::bad(),
                "The axis can move at once. Keep hands and tools away.",
            );
            ui.label(match ask {
                Ask::SwitchOn => {
                    "The motor gets power again and follows its step input. \
                     The machine control does not know how far the axis moved while it was off."
                }
                Ask::ClearAlarms => {
                    "Remove the cause first. Without the alarm the motor can get power again."
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                close = ui.add(theme::primary("Cancel")).clicked();
                go = ui.button(yes).clicked();
            });
        });
        if go {
            self.shared.send(command);
        }
        if go || close || response.should_close() {
            self.ask = None;
        }
    }
}

pub(super) fn explain(ui: &mut egui::Ui, a: &Alarm) {
    for (label, text) in [
        ("Reason", &a.reason),
        ("Check", &a.check),
        ("Remedy", &a.remedy),
    ] {
        if !text.is_empty() {
            ui.label(RichText::new(label).strong());
            ui.label(text);
        }
    }
}
