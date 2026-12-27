// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Settings beside the plots and the line above them.

use super::*;

/// Signal numbers for fast captures. Only the first two may be positions.
const PRESETS: [(&str, &str, [u8; 4]); 4] = [
    (
        "All three",
        "Position error, speed command and feedback, current",
        [2, 4, 5, 8],
    ),
    (
        "Position loop",
        "Position command and feedback, speed command and feedback",
        [0, 1, 4, 5],
    ),
    (
        "Speed loop",
        "Speed command, feedback and filtered feedback, current command",
        [4, 5, 6, 7],
    ),
    (
        "Torque loop",
        "Position error, speed feedback, current command and feedback",
        [2, 5, 7, 8],
    ),
];

impl ScopeTab {
    /// Gives newly chosen signals a fresh view. A capture on screen still shows
    /// the earlier signals, so this waits until it is replaced.
    pub(super) fn renew_views(&mut self) {
        let s = &mut self.settings.fast;
        for slot in 0..4 {
            let id = s.signals[slot];
            if s.view_signals[slot] != id
                && let Some(f) = self.signals.iter().find(|f| f.id == id)
            {
                s.views[slot] = View::new(&f.name, &f.unit);
                s.view_signals[slot] = id;
                self.before_zoom.remove(&(slot as u16));
            }
        }
    }

    pub(super) fn fast_controls(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        if self.fast_picture.is_empty() {
            self.renew_views();
        }
        ui.horizontal(|ui| {
            let repeat = &mut self.settings.fast.repeat;
            for (on, mode) in [(true, Mode::Normal), (false, Mode::Single)] {
                let (name, help) = mode_text(mode);
                ui.selectable_value(repeat, on, name).on_hover_text(help);
            }
        });
        ui.horizontal(|ui| {
            if self.running {
                if ui.button("Stop").clicked() {
                    self.stop(shared);
                }
            } else if ui
                .add_enabled(shared.link == Link::Up, theme::primary("Start"))
                .on_disabled_hover_text("Connect first")
                .clicked()
            {
                self.capture(shared);
            }
        });
        ui.add_enabled_ui(!self.running, |ui| {
            let s = &mut self.settings.fast;
            ui.horizontal(|ui| {
                ui.label("Record at");
                for step in [1, 2, 4, 16] {
                    ui.selectable_value(&mut s.step, step, frequency(step));
                }
                // The drive divides 16 kHz by a whole number.
                ui.add(
                    egui::DragValue::new(&mut s.step)
                        .range(1..=1600)
                        .speed(0.1)
                        .custom_formatter(|step, _| frequency(step as u16))
                        .custom_parser(parse_frequency),
                )
                .on_hover_text("Any frequency from 10 Hz to 16 kHz, for example 400 or 2.5k");
            });
            let ms = fast::sample_time(s.step) * 1000.0;
            let part = |samples: usize| {
                let t = ms * samples as f64;
                if t < 100.0 {
                    format!("{t:.1} ms")
                } else if t < 1000.0 {
                    format!("{t:.0} ms")
                } else {
                    format!("{:.1} s", t / 1000.0)
                }
            };
            ui.weak(format!(
                "Records {}: {} before and {} after the trigger",
                part(fast::SAMPLES),
                part(fast::BEFORE),
                part(fast::SAMPLES - fast::BEFORE)
            ));
            let slots = s.signals.iter().enumerate().map(|(slot, id)| {
                let f = self.signals.iter().find(|f| f.id == *id);
                let (name, unit) = f.map_or(("?", ""), |f| (&*f.name, &*f.unit));
                (slot, name.to_owned(), unit.to_owned())
            });
            let mut edge = edge(s.rising);
            trigger_box(
                ui,
                &slots.collect::<Vec<_>>(),
                &mut s.trigger_slot,
                &mut edge,
                &mut s.level,
                None,
            );
            s.rising = edge == Edge::Rising;
            ui.separator();
            ui.strong("Signals");
            ui.horizontal(|ui| {
                for (name, help, ids) in PRESETS {
                    if ui.small_button(name).on_hover_text(help).clicked() {
                        s.signals = ids;
                    }
                }
            });
            for slot in 0..4 {
                ui.horizontal(|ui| {
                    let text = |f: &FastSignal| format!("{} [{}]", f.name, f.unit);
                    let name = self
                        .signals
                        .iter()
                        .find(|f| f.id == s.signals[slot])
                        .map_or("?".into(), text);
                    egui::ComboBox::from_id_salt(("signal", slot))
                        .width(200.0)
                        .truncate()
                        .selected_text(RichText::new(name).color(theme::trace(slot)))
                        .show_ui(ui, |ui| {
                            // Positions do not fit into the last two slots.
                            for f in self.signals.iter().filter(|f| slot < 2 || !f.wide) {
                                ui.selectable_value(&mut s.signals[slot], f.id, text(f));
                            }
                        });
                });
                if view_controls(ui, slot as u16, &mut s.views[slot]) {
                    self.active = slot as u16;
                    self.refit_scale |= s.views[slot].auto;
                }
            }
            ui.weak("Positions fit only into the first two rows.");
        });
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let mut restart = false;
        ui.horizontal(|ui| {
            for mode in [Mode::Roll, Mode::Normal, Mode::Single] {
                let (name, help) = mode_text(mode);
                restart |= ui
                    .selectable_value(&mut self.settings.mode, mode, name)
                    .on_hover_text(help)
                    .changed()
                    && self.running;
            }
        });
        ui.horizontal(|ui| {
            let done = self.settings.mode == Mode::Single && self.engine.state() == State::Done;
            if self.running && !done {
                if ui.button("Stop").clicked() {
                    self.stop(shared);
                }
                return;
            }
            let ready = shared.link == Link::Up && !self.settings.traces.is_empty();
            let clicked = ui
                .add_enabled(ready, theme::primary("Start"))
                .on_disabled_hover_text("Connect and select a signal first")
                .clicked();
            if clicked && self.running {
                // Still polling: only wait for the next trigger.
                self.engine.arm();
            } else {
                restart |= clicked;
            }
        });
        let s = &mut self.settings;
        ui.horizontal(|ui| {
            ui.label("Time shown");
            for (seconds, name) in [(1.0, "1 s"), (5.0, "5 s"), (20.0, "20 s"), (60.0, "60 s")] {
                ui.selectable_value(&mut s.window, seconds, name);
            }
            ui.add(
                egui::DragValue::new(&mut s.window)
                    .range(0.2..=HISTORY)
                    .speed(0.05)
                    .max_decimals(2)
                    .suffix(" s"),
            )
            .on_hover_text("Any other time: drag, or click and type");
        });
        if s.mode != Mode::Roll {
            let channels = self
                .channels
                .iter()
                .map(|c| (c.address, c.name.clone(), c.unit.clone()))
                .collect::<Vec<_>>();
            restart |= trigger_box(
                ui,
                &channels,
                &mut s.trigger_address,
                &mut s.edge,
                &mut s.level,
                Some(&mut s.pre),
            ) && self.running;
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Signals");
            if ui
                .small_button("All")
                .on_hover_text("Tick every signal")
                .clicked()
            {
                for c in &self.channels {
                    self.settings
                        .traces
                        .entry(c.address)
                        .or_insert_with(|| View::new(&c.name, &c.unit));
                }
                restart |= self.running;
            }
            if ui
                .small_button("None")
                .on_hover_text("Remove every tick")
                .clicked()
            {
                self.settings.traces.clear();
                restart |= self.running;
            }
            if ui
                .small_button("Position, speed, torque")
                .on_hover_text("Show command and feedback of each, and the position error")
                .clicked()
            {
                self.show_standard();
                restart |= self.running;
            }
        });
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for c in &self.channels {
                    let color = self.color(c.address);
                    let value = self.present(c).map_or("–".into(), |v| c.show(v));
                    ui.horizontal(|ui| {
                        let mut on = self.settings.traces.contains_key(&c.address);
                        let text = RichText::new(&c.name);
                        let text = if on { text.color(color) } else { text };
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.monospace(value);
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center)
                                    .with_main_justify(false),
                                |ui| {
                                    let response = ui.checkbox(&mut on, "");
                                    ui.weak(RichText::new(c.number()).monospace());
                                    ui.add(egui::Label::new(text).truncate()).on_hover_text(
                                        format!("{}  {}\n{}", c.code, c.name, c.about),
                                    );
                                    if response.changed() {
                                        if on {
                                            self.settings
                                                .traces
                                                .insert(c.address, View::new(&c.name, &c.unit));
                                        } else {
                                            self.settings.traces.remove(&c.address);
                                        }
                                        restart |= self.running;
                                    }
                                },
                            );
                        });
                    });
                    if let Some(v) = self.settings.traces.get_mut(&c.address)
                        && view_controls(ui, c.address, v)
                    {
                        self.active = c.address;
                        self.refit_scale |= v.auto;
                    }
                }
            });
        if restart {
            self.start(shared);
        }
    }

    /// The drive only tells when a capture is complete, not when it triggers.
    /// With slow sampling that is long after, so this says what to expect.
    fn waiting_text(&self) -> String {
        let dt = fast::sample_time(self.settings.fast.step);
        let before = fast::FILL as f64 * dt;
        let after = (fast::SAMPLES - fast::BEFORE) as f64 * dt;
        let elapsed = self.armed.map_or(0.0, |t| t.elapsed().as_secs_f64());
        if elapsed < before && before >= 0.5 {
            format!(
                "Not ready to trigger yet, {:.0} s left",
                (before - elapsed).ceil()
            )
        } else if after >= 1.0 {
            format!("Waiting for trigger, picture comes about {after:.0} s after it")
        } else {
            "Waiting for trigger".into()
        }
    }

    pub(super) fn header(&mut self, ui: &mut egui::Ui, shared: &mut Shared, picture: &[Sample]) {
        ui.horizontal_wrapped(|ui| {
            let reading;
            let state = match (self.running, self.engine.mode, self.engine.state()) {
                (true, ..) if self.is_fast() => match &self.progress {
                    Some(Progress::Reading(_)) => {
                        reading = format!("Reading {} %", picture.len() * 100 / fast::SAMPLES);
                        (reading.as_str(), theme::good())
                    }
                    _ => {
                        reading = self.waiting_text();
                        (reading.as_str(), theme::warn())
                    }
                },
                (false, ..) if self.is_fast() && !picture.is_empty() => {
                    if picture.len() < fast::SAMPLES {
                        ("Partly read", theme::warn())
                    } else {
                        ("Captured", theme::good())
                    }
                }
                (false, ..) => ("Stopped", Color32::GRAY),
                (true, Mode::Roll, _) => ("Running", theme::good()),
                (_, _, State::Filling) => ("Filling pre-trigger", theme::warn()),
                (_, _, State::Armed) => ("Waiting for trigger", theme::warn()),
                (_, _, State::Triggered) => ("Triggered", theme::good()),
                (_, _, State::Done) => ("Captured", theme::good()),
            };
            ui.colored_label(state.1, state.0);
            if ui
                .button("Reset zoom")
                .on_hover_text("Or double click a plot.\nDrag a rectangle: zoom into it\nMouse wheel: zoom time in and out\nDrag with the right button: move in time")
                .clicked()
            {
                self.reset_zoom();
            }
            if ui
                .button("Auto scale")
                .on_hover_text("Switch every signal back to automatic scale")
                .clicked()
            {
                let addresses: Vec<_> = self.columns().iter().map(|c| c.address).collect();
                for a in addresses {
                    if let Some(v) = self.view_mut(a) {
                        v.auto = true;
                    }
                }
                self.before_zoom.clear();
                self.refit_scale = true;
            }
            for (split, name, help) in [
                (
                    true,
                    "Split",
                    "One plot each for position, speed, torque and the rest",
                ),
                (false, "One plot", "All signals in the same plot"),
            ] {
                if ui
                    .selectable_value(&mut self.settings.split, split, name)
                    .on_hover_text(help)
                    .changed()
                {
                    self.refit_scale = true;
                    self.refit = true;
                }
            }
            if ui
                .add_enabled(self.can_keep(picture), egui::Button::new("Keep as reference"))
                .on_hover_text("Shows this picture faintly behind the next ones, to compare them")
                .on_disabled_hover_text("Needs a finished picture with a trigger, live or fast")
                .clicked()
            {
                self.keep_reference(picture);
            }
            if ui
                .add_enabled(!picture.is_empty(), egui::Button::new("Save CSV…"))
                .clicked()
            {
                shared.dialog(
                    shared.folders.csv.clone(),
                    |d| {
                        d.add_filter("CSV", &["csv"])
                            .set_file_name("plot.csv")
                            .save_file()
                    },
                    Picked::SaveCsv,
                );
            }
            if self.is_fast() {
                if let Some((setup, _)) = self.fast_setup {
                    ui.weak(format!("Recorded at {}", frequency(setup.step)));
                }
            } else {
                if let Some(r) = self.rate() {
                    ui.weak(format!("{r:.0} samples/s")).on_hover_text(format!(
                        "Events shorter than {:.0} ms can be missed. Use Fast capture for those.",
                        1000.0 / r
                    ));
                }
            }
        });
    }
}

/// Samples per second for a sample time in steps of 1/16 ms.
pub(super) fn frequency(step: u16) -> String {
    let hz = 1.0 / fast::sample_time(step.max(1));
    if hz >= 999.5 {
        let digits = if (hz / 1000.0).fract() < 1e-6 { 0 } else { 2 };
        format!("{:.digits$} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

/// Reads "400", "2.5k" or "16 kHz" as the nearest possible sample time.
fn parse_frequency(text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase();
    let number = text.trim_end_matches("hz").trim_end();
    let (number, factor) = match number.strip_suffix('k') {
        Some(n) => (n.trim_end(), 1000.0),
        None => (number, 1.0),
    };
    let hz = number.parse::<f64>().ok()? * factor;
    (hz > 0.0).then(|| (16e3 / hz).round().clamp(1.0, 1600.0))
}

fn mode_text(mode: Mode) -> (&'static str, &'static str) {
    match mode {
        Mode::Roll => ("Continuous", "Newest values scroll through"),
        Mode::Normal => ("Trigger repeat", "New picture for every trigger"),
        Mode::Single => ("Trigger once", "Stops after the first trigger"),
    }
}

/// The trigger settings, alike for live values and fast captures. Signals come
/// as key, name and unit. Without `pre` the drive's own scope triggers, which
/// can do less. Returns whether another signal was chosen.
fn trigger_box<K: Copy + PartialEq>(
    ui: &mut egui::Ui,
    signals: &[(K, String, String)],
    key: &mut K,
    edge: &mut Edge,
    level: &mut f64,
    pre: Option<&mut f64>,
) -> bool {
    let text = |(_, name, unit): &(K, String, String)| {
        if unit.is_empty() {
            name.clone()
        } else {
            format!("{name} [{unit}]")
        }
    };
    let before = *key;
    ui.group(|ui| {
        ui.strong("Trigger");
        let chosen = signals.iter().find(|s| s.0 == *key);
        egui::ComboBox::from_id_salt("trigger")
            .width(ui.available_width() - 8.0)
            .selected_text(chosen.map_or("Choose…".into(), text))
            .show_ui(ui, |ui| {
                for s in signals {
                    ui.selectable_value(key, s.0, text(s));
                }
                if pre.is_none() {
                    ui.weak("Only the four recorded signals can trigger");
                }
            });
        ui.horizontal(|ui| {
            ui.selectable_value(edge, Edge::Rising, "Rising");
            ui.selectable_value(edge, Edge::Falling, "Falling");
            ui.add_enabled_ui(pre.is_some(), |ui| {
                ui.selectable_value(edge, Edge::Both, "Both")
                    .on_disabled_hover_text("The drive triggers on one direction only");
            });
        });
        ui.horizontal(|ui| {
            let unit = chosen.map_or("", |s| &s.2);
            ui.add(
                egui::DragValue::new(level)
                    .speed(1.0)
                    .prefix("Level ")
                    .suffix(format!(" {unit}")),
            );
            let fixed = pre.is_none();
            let mut drive = fast::BEFORE as f64 / fast::SAMPLES as f64;
            let part = pre.unwrap_or(&mut drive);
            let mut percent = *part * 100.0;
            let value = egui::DragValue::new(&mut percent)
                .range(0.0..=95.0)
                .max_decimals(0)
                .suffix(" % before");
            if ui
                .add_enabled(!fixed, value)
                .on_disabled_hover_text("Fixed in the drive")
                .changed()
            {
                *part = percent / 100.0;
            }
        });
    });
    *key != before
}

/// Size, position and plot of one signal. Returns whether anything changed.
fn view_controls(ui: &mut egui::Ui, id: u16, v: &mut View) -> bool {
    let before = *v;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add_space(24.0);
        if ui
            .small_button("−")
            .on_hover_text("Fewer units per division: larger curve")
            .clicked()
        {
            v.step(false);
        }
        ui.add(
            egui::DragValue::new(&mut v.div)
                .range(1e-4..=1e9)
                .speed(before.div * 0.01)
                .max_decimals(4)
                .suffix(" /div"),
        )
        .on_hover_text("Units per division: drag, or click and type");
        if ui
            .small_button("+")
            .on_hover_text("More units per division: smaller curve")
            .clicked()
        {
            v.step(true);
        }
        ui.add(
            egui::DragValue::new(&mut v.bias)
                .speed(0.05)
                .max_decimals(2)
                .prefix("Bias "),
        )
        .on_hover_text(
            "Moves the curve, in divisions. Or drag its arrow at the left edge of the plot",
        );
        // Changing size or position by hand ends automatic scaling.
        if v.div != before.div || v.bias != before.bias {
            v.auto = false;
        }
        ui.toggle_value(&mut v.auto, "Auto")
            .on_hover_text("Fit this signal to the plot and follow it");
        egui::ComboBox::from_id_salt(("plot", id))
            .width(70.0)
            .selected_text(v.plot.name())
            .show_ui(ui, |ui| {
                for q in Quantity::ALL {
                    ui.selectable_value(&mut v.plot, q, q.name());
                }
            })
            .response
            .on_hover_text("Plot for this signal");
    });
    *v != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequencies() {
        // Register value + 1 and name, from JMC's `ScopeInit.ini`.
        for (step, name) in [(1, "16 kHz"), (2, "8 kHz"), (8, "2 kHz"), (10, "1.60 kHz")] {
            assert_eq!(frequency(step), name);
        }
        for (step, name) in [
            (16, "1 kHz"),
            (25, "640 Hz"),
            (128, "125 Hz"),
            (320, "50 Hz"),
        ] {
            assert_eq!(frequency(step), name);
        }
        for (text, step) in [
            ("16 kHz", 1.0),
            ("1.6k", 10.0),
            ("200 Hz", 80.0),
            ("50", 320.0),
        ] {
            assert_eq!(parse_frequency(text), Some(step));
        }
        assert_eq!(parse_frequency("fast"), None);
        assert_eq!(parse_frequency("0"), None);
    }
}
