// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Scope with live values or with the fast captures of the drive.

use super::params::ParamsTab;
use super::{Link, Picked, Shared, channel_label, theme};
use crate::compare;
use crate::fast::{self, Progress};
use crate::model::{Channel, FastSignal};
use crate::scope::{Edge, HISTORY, Mode, Sample, Scope, State, Trigger, to_csv};
use crate::view::{self, Extent, HALF, Quantity, View};
use crate::worker::Command;
use eframe::egui::{self, Color32, RichText};
use egui_plot::{HLine, Line, LineStyle, Plot, PlotPoints, VLine};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

/// Position, speed and torque of the 512 and 513 families: command, feedback
/// and position error.
const STANDARD: [u16; 7] = [0x0834, 0x0836, 0x0838, 0x0841, 0x0842, 0x0843, 0x0844];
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

/// How near the pointer must be to grab a line, in points.
const GRAB: f32 = 6.0;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
struct FastSettings {
    signals: [u8; 4],
    views: [View; 4],
    /// Signals the views were made for.
    view_signals: [u8; 4],
    trigger_slot: usize,
    /// In the unit of the triggering signal.
    level: f64,
    rising: bool,
    /// Sample time in steps of 1/16 ms.
    step: u16,
    repeat: bool,
}

impl Default for FastSettings {
    fn default() -> Self {
        Self {
            // Position error, speed command, speed, current.
            signals: [2, 4, 5, 8],
            view_signals: [2, 4, 5, 8],
            views: [
                View::new("Position follow error", "bit"),
                View::new("Speed instruction", "rpm"),
                View::new("Speed feedback", "rpm"),
                View::new("Current feedback", "%"),
            ],
            trigger_slot: 3,
            level: 50.0,
            rising: true,
            step: 1,
            repeat: false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScopeSettings {
    use_fast: bool,
    fast: FastSettings,
    /// Shown channels by register.
    traces: BTreeMap<u16, View>,
    /// One plot per quantity instead of a common one.
    split: bool,
    trigger_address: u16,
    level: f64,
    edge: Edge,
    window: f64,
    pre: f64,
    mode: Mode,
}

impl Default for ScopeSettings {
    fn default() -> Self {
        Self {
            use_fast: false,
            fast: FastSettings::default(),
            traces: BTreeMap::new(),
            split: true,
            trigger_address: 0x0842,
            level: 100.0,
            edge: Edge::Rising,
            window: 5.0,
            pre: 0.25,
            mode: Mode::Roll,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Handle {
    Level,
    A,
    B,
    /// Zero mark of a signal at the left edge.
    Zero(u16),
}

/// A picture kept to compare later ones with.
struct Reference {
    fast: bool,
    columns: Vec<Channel>,
    picture: Vec<Sample>,
    /// Parameters of the drive when it was made.
    params: Vec<Option<i32>>,
    /// How it was made. Pictures made in another way do not line up.
    trigger: String,
}

pub struct ScopeTab {
    pub settings: ScopeSettings,
    channels: Vec<Channel>,
    /// Channels in the running measurement, in sample order.
    polled: Vec<Channel>,
    running: bool,
    engine: Scope,
    latest: Vec<f64>,
    /// Present values of all channels, for the list.
    overview: BTreeMap<u16, f64>,
    overview_on: bool,
    times: VecDeque<f64>,
    /// Times in the recorded data, so rolling cursors move with the curves.
    cursors: Option<(f64, f64)>,
    /// Time on the axis under the mouse, common to all plots.
    pointer: Option<f64>,
    /// When the fast capture was started.
    armed: Option<std::time::Instant>,
    /// Corner and plot of the rectangle being drawn.
    area: Option<(egui::Pos2, usize)>,
    /// Time range to show, first for the next frame, then in all plots.
    next_zoom: Option<(f64, f64)>,
    zoom_to: Option<(f64, f64)>,
    /// Views before zooming in height.
    before_zoom: BTreeMap<u16, View>,
    /// Left end of the time axis after zooming and moving.
    shown_from: f64,
    shown_to: f64,
    /// Grabbed line and the plot it was grabbed in.
    drag: Option<(Handle, usize)>,
    hover: Option<Handle>,
    /// Show the whole time range again.
    refit: bool,
    /// Fit all automatic scales now.
    refit_scale: bool,
    /// Signal whose units are written on the vertical axis.
    active: u16,
    signals: Vec<FastSignal>,
    /// Last fast capture with the signals and settings it was made with.
    fast_picture: Vec<Sample>,
    fast_columns: Vec<Channel>,
    fast_setup: Option<(fast::Setup, [f64; 4])>,
    progress: Option<Progress>,
    reference: Option<Reference>,
    /// A picture was finished and its parameters are not noted yet.
    finished: bool,
    /// Parameters of the drive when the picture on screen was made.
    picture_params: Vec<Option<i32>>,
}

impl ScopeTab {
    pub fn new(settings: ScopeSettings) -> Self {
        let trigger = Trigger {
            channel: 0,
            level: 0.0,
            edge: Edge::Rising,
            window: 1.0,
            pre: 0.0,
        };
        Self {
            settings,
            channels: Vec::new(),
            polled: Vec::new(),
            running: false,
            engine: Scope::new(Mode::Roll, trigger),
            latest: Vec::new(),
            overview: BTreeMap::new(),
            overview_on: false,
            times: VecDeque::new(),
            cursors: None,
            pointer: None,
            armed: None,
            area: None,
            next_zoom: None,
            zoom_to: None,
            before_zoom: BTreeMap::new(),
            shown_from: 0.0,
            shown_to: 0.0,
            drag: None,
            hover: None,
            refit: true,
            refit_scale: true,
            active: 0x0842,
            signals: Vec::new(),
            fast_picture: Vec::new(),
            fast_columns: Vec::new(),
            fast_setup: None,
            progress: None,
            reference: None,
            finished: false,
            picture_params: Vec::new(),
        }
    }

    pub fn set_channels(&mut self, channels: Vec<Channel>, signals: Vec<FastSignal>) {
        self.channels = channels;
        self.signals = signals;
        if self.settings.traces.is_empty() {
            self.show_standard();
        }
        self.fast_picture.clear();
        self.fast_columns.clear();
        self.polled.clear();
        self.latest.clear();
        self.engine.clear();
        self.reference = None;
        self.picture_params.clear();
    }

    /// Remembers which parameters a new picture was made with.
    pub fn note_params(&mut self, params: &ParamsTab) {
        if std::mem::take(&mut self.finished) {
            self.picture_params = params.snapshot();
        }
    }

    /// Trigger and frequency of the picture on screen.
    fn made_with(&self) -> String {
        let name = |c: Option<&Channel>| c.map_or(String::new(), |c| c.name.clone());
        if self.is_fast() {
            let Some((s, factors)) = self.fast_setup else {
                return String::new();
            };
            let slot = usize::from(s.trigger_slot);
            let edge = if s.rising {
                Edge::Rising
            } else {
                Edge::Falling
            };
            let level = f64::from(s.level) * factors[slot];
            let name = name(self.fast_columns.get(slot));
            format!("{name} {edge:?} {level:.1}, {}", frequency(s.step))
        } else {
            let t = &self.engine.trigger;
            let name = name(self.polled.get(t.channel));
            format!("{name} {:?} {:.1}", t.edge, t.level)
        }
    }

    /// Whether there is a finished picture that lines up at a trigger.
    fn can_keep(&self, picture: &[Sample]) -> bool {
        self.triggered()
            && picture.len() > 1
            && !matches!(self.progress, Some(Progress::Reading(_)))
    }

    fn keep_reference(&mut self, picture: &[Sample]) {
        self.reference = Some(Reference {
            fast: self.is_fast(),
            columns: self.columns().to_vec(),
            picture: picture.to_vec(),
            params: self.picture_params.clone(),
            trigger: self.made_with(),
        });
        self.refit_scale = true;
    }

    /// The reference, if it belongs to the kind of picture on screen.
    fn reference(&self) -> Option<&Reference> {
        self.reference
            .as_ref()
            .filter(|r| r.fast == self.is_fast() && self.triggered())
    }

    /// The reference and its column for a signal on screen.
    fn reference_of(&self, c: &Channel) -> Option<(&Reference, usize)> {
        let r = self.reference()?;
        let same = |o: &Channel| o.name == c.name && o.unit == c.unit;
        Some((r, r.columns.iter().position(same)?))
    }

    /// Asks for all present values while the list is on screen.
    pub fn request_overview(&mut self, visible: bool, shared: &Shared) {
        let on = visible && !self.is_fast();
        if on != self.overview_on {
            self.overview_on = on;
            self.overview.clear();
            let channels = if on {
                self.channels.clone()
            } else {
                Vec::new()
            };
            shared.send(Command::Overview(channels));
        }
    }

    pub fn set_overview(&mut self, values: Vec<(u16, f64)>) {
        if self.overview_on {
            self.overview = values.into_iter().collect();
        }
    }

    /// The newest value of a channel, from the measurement if it is part of it.
    fn present(&self, c: &Channel) -> Option<f64> {
        let measured = self.polled.iter().position(|p| p == c);
        measured
            .filter(|_| self.running)
            .and_then(|i| self.latest.get(i))
            .or_else(|| self.overview.get(&c.address))
            .copied()
    }

    pub fn stopped(&mut self) {
        self.running = false;
        self.progress = None;
    }

    pub fn push(&mut self, sample: Sample) {
        // Samples of an earlier channel selection may still be on their way.
        if !self.running || sample.values.len() != self.polled.len() {
            return;
        }
        self.times.push_back(sample.t);
        while self.times.len() > 200 {
            self.times.pop_front();
        }
        self.latest.clone_from(&sample.values);
        // Samples keep coming after a capture and must not undo zooming.
        let before = self.engine.state();
        let waiting = before != State::Done;
        self.engine.push(sample);
        self.finished |= matches!(before, State::Armed | State::Triggered)
            && matches!(self.engine.state(), State::Filling | State::Done);
        if waiting && self.engine.mode == Mode::Single && self.engine.state() == State::Done {
            self.refit = true;
        }
    }

    fn is_fast(&self) -> bool {
        self.settings.use_fast && !self.signals.is_empty()
    }

    fn signal(&self, slot: usize) -> Option<&FastSignal> {
        let id = self.settings.fast.signals[slot];
        self.signals.iter().find(|s| s.id == id)
    }

    fn capture(&mut self, shared: &mut Shared) {
        let s = self.settings.fast;
        let factors = [0, 1, 2, 3].map(|i| self.signal(i).map_or(1.0, |f| f.factor));
        let setup = fast::Setup {
            signals: s.signals,
            trigger_slot: s.trigger_slot as u8,
            level: (s.level / factors[s.trigger_slot]).round() as i32,
            rising: s.rising,
            step: s.step,
        };
        self.fast_setup = Some((setup, factors));
        self.running = true;
        self.progress = Some(Progress::Waiting);
        self.armed = Some(std::time::Instant::now());
        shared.info("Fast capture waits for its trigger");
        shared.send(Command::Capture(setup));
    }

    pub fn fast_progress(&mut self, progress: Progress, shared: &mut Shared) {
        // A capture that was stopped may still report.
        if !self.running || !self.is_fast() {
            return;
        }
        let Some((setup, factors)) = self.fast_setup else {
            return;
        };
        let (rows, done) = match &progress {
            Progress::Waiting => {
                self.progress = Some(progress);
                return;
            }
            Progress::Reading(rows) => (rows, false),
            Progress::Done(rows) => (rows, true),
        };
        let first = !matches!(self.progress, Some(Progress::Reading(_)));
        if first || done {
            self.fast_picture.clear();
        }
        let dt = fast::sample_time(setup.step);
        let from = self.fast_picture.len();
        self.fast_picture
            .extend(rows.iter().enumerate().map(|(i, row)| {
                Sample {
                    t: ((from + i) as f64 - fast::BEFORE as f64) * dt,
                    values: row
                        .iter()
                        .zip(factors)
                        .map(|(v, f)| f64::from(*v) * f)
                        .collect(),
                }
            }));
        if first {
            self.begin_picture(setup, factors);
            shared.info("Reading the capture from the drive");
        }
        if !done {
            self.progress = Some(progress);
            return;
        }
        self.refit_scale = true;
        self.progress = None;
        self.running = false;
        self.finished = true;
        shared.info("Fast capture complete");
        if self.settings.fast.repeat {
            self.capture(shared);
        }
    }

    /// Columns and views for a new capture, when its first samples arrive.
    fn begin_picture(&mut self, setup: fast::Setup, factors: [f64; 4]) {
        self.renew_views();
        self.fast_columns = setup
            .signals
            .iter()
            .enumerate()
            .map(|(slot, id)| {
                let s = self.signals.iter().find(|s| s.id == *id);
                Channel {
                    code: String::new(),
                    about: String::new(),
                    name: s.map_or(format!("Signal {id}"), |s| s.name.clone()),
                    unit: s.map_or(String::new(), |s| s.unit.clone()),
                    // Here only a key for colour and factor.
                    address: slot as u16,
                    wide: slot < 2,
                    signed: true,
                    decimals: if factors[slot] < 0.1 {
                        2
                    } else {
                        u8::from(factors[slot] < 1.0)
                    },
                }
            })
            .collect();
        // Repeated captures keep the chosen part of the picture.
        self.refit |= !self.settings.fast.repeat;
        self.refit_scale = true;
    }

    fn columns(&self) -> &[Channel] {
        if self.is_fast() {
            &self.fast_columns
        } else {
            &self.polled
        }
    }

    /// Size and position on screen, or nothing if the channel is hidden.
    fn view(&self, address: u16) -> Option<View> {
        if self.is_fast() {
            self.settings.fast.views.get(usize::from(address)).copied()
        } else {
            self.settings.traces.get(&address).copied()
        }
    }

    fn show_standard(&mut self) {
        self.settings.traces = self
            .channels
            .iter()
            .filter(|c| STANDARD.contains(&c.address))
            .map(|c| (c.address, View::new(&c.name, &c.unit)))
            .collect();
    }

    fn set_view(&mut self, address: u16, view: View) {
        let slot = if self.is_fast() {
            self.settings.fast.views.get_mut(usize::from(address))
        } else {
            self.settings.traces.get_mut(&address)
        };
        if let Some(v) = slot {
            *v = view;
        }
    }

    fn trigger_view(&self) -> Option<View> {
        self.view(if self.is_fast() {
            self.settings.fast.trigger_slot as u16
        } else {
            self.settings.trigger_address
        })
    }

    /// Which plot a view belongs to.
    fn plot_of(&self, v: View) -> usize {
        if self.settings.split {
            v.plot as usize
        } else {
            0
        }
    }

    /// Fits all signals with automatic scale that need it.
    fn follow_signals(&mut self, picture: &[Sample]) {
        if picture.len() < 2 {
            return;
        }
        for plot in 0..Quantity::ALL.len() {
            let mut addresses = Vec::new();
            let mut extents = Vec::new();
            for (i, c) in self.columns().iter().enumerate() {
                let Some(v) = self.view(c.address) else {
                    continue;
                };
                if !v.auto || self.plot_of(v) != plot {
                    continue;
                }
                // The reference must fit too.
                let old = self.reference_of(c);
                let old = || {
                    old.iter()
                        .flat_map(|(r, k)| r.picture.iter().map(|s| s.values[*k]))
                };
                let values = || picture.iter().map(|s| s.values[i]).chain(old());
                addresses.push((c.address, v));
                extents.push(Extent {
                    key: view::scale_key(&c.name, &c.unit),
                    low: values().fold(f64::INFINITY, f64::min),
                    high: values().fold(f64::NEG_INFINITY, f64::max),
                    resolution: 0.1_f64.powi(c.decimals.into()),
                });
            }
            let wanted = view::fit(&extents);
            let change = |key: &str| {
                addresses
                    .iter()
                    .zip(&extents)
                    .zip(&wanted)
                    .any(|(((_, v), e), w)| e.key == key && view::outgrown(*v, e, *w))
            };
            for (((address, v), e), (div, bias)) in addresses.iter().zip(&extents).zip(&wanted) {
                // Signals sharing a scale always change together.
                let alike = addresses
                    .iter()
                    .zip(&extents)
                    .filter(|(_, o)| o.key == e.key)
                    .all(|((_, o), _)| o.div == v.div && o.bias == v.bias);
                if self.refit_scale || !alike || change(&e.key) {
                    self.set_view(
                        *address,
                        View {
                            div: *div,
                            bias: *bias,
                            ..*v
                        },
                    );
                }
            }
        }
        self.refit_scale = false;
    }

    fn triggered(&self) -> bool {
        self.is_fast() || self.engine.mode != Mode::Roll
    }

    fn level(&self) -> f64 {
        if self.is_fast() {
            self.settings.fast.level
        } else {
            self.settings.level
        }
    }

    fn rate(&self) -> Option<f64> {
        let span = self.times.back()? - self.times.front()?;
        (self.times.len() > 5 && span > 0.0).then(|| (self.times.len() - 1) as f64 / span)
    }

    fn sync_engine(&mut self) {
        let s = &self.settings;
        let channel = self
            .polled
            .iter()
            .position(|c| c.address == s.trigger_address)
            .unwrap_or(usize::MAX);
        let trigger = Trigger {
            channel,
            level: s.level,
            edge: s.edge,
            window: s.window,
            pre: s.pre,
        };
        if trigger != self.engine.trigger || s.mode != self.engine.mode {
            let reshaped = s.mode != self.engine.mode || s.window != self.engine.trigger.window;
            let rolling = s.mode == Mode::Roll && self.engine.mode == Mode::Roll;
            if (s.mode == Mode::Roll) != (self.engine.mode == Mode::Roll) {
                // Rolling and triggered pictures count time differently.
                self.cursors = None;
            }
            self.engine.trigger = trigger;
            self.engine.mode = s.mode;
            // Rolling data stays valid whatever the settings are.
            if !rolling {
                self.engine.arm();
            }
            self.refit |= reshaped;
        }
    }

    fn start(&mut self, shared: &mut Shared) {
        let s = &self.settings;
        self.polled = self
            .channels
            .iter()
            .filter(|c| {
                s.traces.contains_key(&c.address)
                    || (s.mode != Mode::Roll && c.address == s.trigger_address)
            })
            .cloned()
            .collect();
        if s.mode == Mode::Roll {
            // The marked data is about to be forgotten.
            self.cursors = None;
        }
        self.engine.clear();
        self.times.clear();
        self.latest.clear();
        self.running = !self.polled.is_empty();
        self.refit = true;
        self.sync_engine();
        shared.send(Command::Monitor(self.polled.clone()));
        if self.running {
            shared.info("Measuring");
        }
    }

    fn stop(&mut self, shared: &mut Shared) {
        self.running = false;
        self.progress = None;
        // Ends live polling and a waiting capture.
        shared.send(Command::Monitor(Vec::new()));
        shared.info("Measurement stopped");
    }

    /// Samples on screen: time relative to the trigger, or to now when rolling.
    /// Recorded time that is shown as 0 on the time axis.
    fn origin(&self) -> f64 {
        if self.is_fast() || self.engine.mode != Mode::Roll {
            return 0.0;
        }
        self.engine.buffer().last().map_or(0.0, |s| s.t)
    }

    /// Values at a recorded time, also if it has left the screen.
    fn values_at(&self, t: f64) -> Option<Vec<f64>> {
        if !self.is_fast() && self.engine.mode == Mode::Roll {
            nearest(self.engine.buffer(), t).map(|s| s.values.clone())
        } else {
            nearest(self.picture().iter(), t).map(|s| s.values.clone())
        }
    }

    fn picture(&self) -> Vec<Sample> {
        if self.is_fast() {
            return self.fast_picture.clone();
        }
        if self.engine.mode != Mode::Roll {
            return self.engine.capture().to_vec();
        }
        let end = self.engine.buffer().last().map_or(0.0, |s| s.t);
        // Zooming out reaches back to older data.
        let start = end - self.settings.window.max(-self.shown_from);
        self.engine
            .buffer()
            .filter(|s| s.t >= start)
            .map(|s| Sample {
                t: s.t - end,
                values: s.values.clone(),
            })
            .collect()
    }

    pub fn save_csv(&self, path: &Path, shared: &mut Shared) {
        let names: Vec<String> = self.columns().iter().map(channel_label).collect();
        match std::fs::write(path, to_csv(&names, &self.picture())) {
            Ok(()) => shared.info(format!("Saved {}", path.display())),
            Err(e) => shared.error(format!("Cannot save {}: {e}", path.display())),
        }
    }

    fn color(&self, address: u16) -> Color32 {
        if self.is_fast() {
            return theme::trace(usize::from(address));
        }
        let i = self
            .settings
            .traces
            .keys()
            .position(|a| *a == address)
            .unwrap_or(0);
        theme::trace(i)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, shared: &mut Shared, params: &ParamsTab) {
        egui::Panel::left("scope_channels")
            .default_size(360.0)
            .size_range(260.0..=480.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                let mut use_fast = self.is_fast();
                if !self.signals.is_empty() {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut use_fast, false, "Live values")
                            .on_hover_text("Many channels for any time, about 50 to 100 samples per second");
                        ui.selectable_value(&mut use_fast, true, "Fast capture")
                            .on_hover_text("The drive records four signals itself, up to 16 000 samples per second");
                    });
                    ui.separator();
                }
                if use_fast != self.is_fast() {
                    if self.running {
                        self.stop(shared);
                    }
                    self.settings.use_fast = use_fast;
                    self.before_zoom.clear();
                    self.cursors = None;
                    self.refit = true;
                }
                if use_fast {
                    self.fast_controls(ui, shared);
                } else {
                    self.controls(ui, shared);
                }
            });
        egui::CentralPanel::default().show(ui, |ui| {
            self.sync_engine();
            let picture = self.picture();
            self.header(ui, shared, &picture);
            self.follow_signals(&picture);
            if self.reference().is_some() {
                egui::Panel::bottom("comparison")
                    .show(ui, |ui| self.comparison(ui, &picture, params));
            }
            if self.cursors.is_some() {
                egui::Panel::bottom("cursor_values").show(ui, |ui| self.cursor_table(ui, &picture));
            }
            self.plots(ui, &picture);
        });
    }

    /// Gives newly chosen signals a fresh view. A capture on screen still shows
    /// the earlier signals, so this waits until it is replaced.
    fn renew_views(&mut self) {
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

    fn fast_controls(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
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
            let mut edge = if s.rising {
                Edge::Rising
            } else {
                Edge::Falling
            };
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

    fn controls(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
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

    fn header(&mut self, ui: &mut egui::Ui, shared: &mut Shared, picture: &[Sample]) {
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
                    if let Some(v) = self.view(a) {
                        self.set_view(a, View { auto: true, ..v });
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
            let mut on = self.cursors.is_some();
            if ui.checkbox(&mut on, "Cursors").changed() {
                self.cursors = on.then(|| self.fresh_cursors(picture));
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

    fn handle_position(&self, h: Handle) -> f64 {
        match (h, self.cursors) {
            (Handle::Level, _) => self
                .trigger_view()
                .map_or(f64::NAN, |v| v.to_screen(self.level())),
            (Handle::Zero(a), _) => self.view(a).map_or(f64::NAN, |v| v.bias.clamp(-HALF, HALF)),
            (Handle::A, Some((a, _))) => a - self.origin(),
            (Handle::B, Some((_, b))) => b - self.origin(),
            _ => f64::NAN,
        }
    }

    /// One plot per quantity, with a common time axis and common cursors.
    fn plots(&mut self, ui: &mut egui::Ui, picture: &[Sample]) {
        let mut used: Vec<usize> = self
            .columns()
            .iter()
            .filter_map(|c| Some(self.plot_of(self.view(c.address)?)))
            .collect();
        used.sort_unstable();
        used.dedup();
        if used.is_empty() {
            used.push(0);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        // Every plot may claim the pointer again.
        let hover = self.hover.take();
        self.hover = hover.filter(|_| ui.input(|i| i.pointer.primary_down()));
        const AXIS: f32 = 36.0;
        // A clear gap between the plots.
        ui.spacing_mut().item_spacing.y = 14.0;
        let gaps = 14.0 * used.len() as f32;
        let height = ((ui.available_height() - AXIS - gaps) / used.len() as f32).max(60.0);
        // Each plot shows the time the mouse had in the last frame.
        let before = self.pointer;
        let mut pointer = None;
        for (n, plot) in used.iter().enumerate() {
            let last = n + 1 == used.len();
            let height = if last { height + AXIS } else { height };
            self.pointer = before;
            if let Some(t) = self.plot(ui, picture, *plot, height, last) {
                pointer = Some(t);
            }
        }
        self.pointer = pointer;
        if pointer != before {
            ui.ctx().request_repaint();
        }
        self.zoom_to = self.next_zoom.take();
        self.refit = false;
        let double = ui.input(|i| {
            i.pointer
                .button_double_clicked(egui::PointerButton::Primary)
        });
        if pointer.is_some() && double {
            self.reset_zoom();
        }
    }

    fn plot(
        &mut self,
        ui: &mut egui::Ui,
        picture: &[Sample],
        index: usize,
        height: f32,
        last: bool,
    ) -> Option<f64> {
        let triggered = self.triggered();
        let here: Vec<(usize, Channel, View)> = self
            .columns()
            .iter()
            .enumerate()
            .filter_map(|(i, c)| Some((i, c.clone(), self.view(c.address)?)))
            .filter(|(_, _, v)| self.plot_of(*v) == index)
            .collect();
        let link = egui::Id::unique("scope_time");
        let mut plot = Plot::new(("scope", index))
            .height(height)
            .link_axis(link, [true, false])
            .link_cursor(link, [true, false])
            .show_axes([last, true])
            // Zooming and moving is done below, for all plots alike.
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_axis_zoom_drag(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .y_grid_spacer(egui_plot::uniform_grid_spacer(|_| [1.0, 5.0, 10.0]))
            .y_axis_min_width(76.0)
            .label_formatter(|_| None);
        // A longer legend would cover the curves.
        if here.len() <= 5 {
            plot = plot.legend(egui_plot::Legend::default().background_alpha(0.35));
        }
        if last {
            plot = plot.x_axis_label(if triggered {
                "Time from trigger [s]"
            } else {
                "Time [s]"
            });
        }
        // The axis shows the units of the signal that was changed last.
        if let Some((_, c, v)) = here.iter().min_by_key(|(_, c, _)| c.address != self.active) {
            let v = *v;
            let label = if self.settings.split {
                format!("{} [{}]", v.plot.name(), c.unit)
            } else {
                channel_label(c)
            };
            plot = plot
                .y_axis_label(RichText::new(label).color(self.color(c.address)))
                .y_axis_formatter(move |mark, _| view::short(v.to_value(mark.value), v.div));
        }
        if self.refit {
            plot = plot.reset();
        }
        let refit = self.refit;
        let window = self.settings.window;
        let x_range = if self.is_fast() {
            let step = self
                .fast_setup
                .map_or(self.settings.fast.step, |f| f.0.step);
            let dt = fast::sample_time(step);
            -(fast::BEFORE as f64) * dt..=(fast::SAMPLES - fast::BEFORE) as f64 * dt
        } else if triggered {
            -window * self.settings.pre..=window * (1.0 - self.settings.pre)
        } else {
            -window..=0.0
        };
        // Zooming out and moving end where the samples end.
        let limits = if self.is_fast() || triggered {
            picture.first().zip(picture.last()).map(|(a, b)| (a.t, b.t))
        } else {
            let first = self.engine.buffer().next();
            first.map(|s| (s.t - self.origin(), 0.0))
        }
        .filter(|(a, b)| b - a > 5e-4);
        let mut lines = Vec::new();
        // First, so the reference lies behind.
        for (_, c, v) in &here {
            if let Some((r, k)) = self.reference_of(c) {
                let points: PlotPoints<'_> = r
                    .picture
                    .iter()
                    .map(|s| [s.t, v.to_screen(s.values[k])])
                    .collect();
                lines.push(
                    Line::new("", points)
                        .color(self.color(c.address).gamma_multiply(0.45))
                        .width(1.6),
                );
            }
        }
        for (i, c, v) in &here {
            let points: PlotPoints<'_> = picture
                .iter()
                .map(|s| [s.t, v.to_screen(s.values[*i])])
                .collect();
            lines.push(
                Line::new(c.name.clone(), points)
                    .color(self.color(c.address))
                    .width(1.6),
            );
        }
        // NaN if the triggering signal is not shown.
        let level = Some(self.handle_position(Handle::Level))
            .filter(|y| triggered && !y.is_nan() && self.level_plot() == Some(index));
        let address = if self.is_fast() {
            self.settings.fast.trigger_slot as u16
        } else {
            self.settings.trigger_address
        };
        let channel = self.columns().iter().find(|c| c.address == address);
        let unit = channel.map_or("", |c| c.unit.as_str());
        let trigger_name = format!("Trigger at {} {unit}", self.level());
        let origin = self.origin();
        let zoom_to = self.zoom_to;
        let cursors = self.cursors.map(|(a, b)| (a - origin, b - origin));
        let response = plot.show(ui, move |p| {
            if refit {
                p.set_plot_bounds_x(x_range);
            }
            p.set_auto_bounds([false, false]);
            if let Some((low, high)) = zoom_to {
                p.set_plot_bounds_x(low..=high);
            }
            // The wheel zooms the time at the pointer, sideways scrolling and
            // dragging with the right or middle button move it.
            let (wheel, pinch) = p.ctx().input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
            let r = p.response();
            let mut shift = if r.hovered() { wheel.x } else { 0.0 };
            if r.dragged_by(egui::PointerButton::Secondary)
                || r.dragged_by(egui::PointerButton::Middle)
            {
                shift += r.drag_delta().x;
            }
            let part = if r.hovered() {
                (-f64::from(wheel.y) / 200.0).exp() / f64::from(pinch)
            } else {
                1.0
            };
            let pixels = f64::from(r.rect.width());
            let at = p.pointer_coordinate();
            if (part != 1.0 || shift != 0.0)
                && let Some(at) = at
                && let Some((first, last)) = limits
            {
                let bounds = p.plot_bounds();
                let (low, high) = (bounds.min()[0], bounds.max()[0]);
                // A view wider than the data only gets narrower.
                if part < 1.0 || high - low < last - first {
                    let width = ((high - low) * part).clamp(5e-4, last - first);
                    let left = (at.x - low) / (high - low);
                    let low = at.x - left * width - f64::from(shift) / pixels * width;
                    let low = low.clamp(first, last - width);
                    p.set_plot_bounds_x(low..=low + width);
                }
            }
            p.set_plot_bounds_y(-HALF..=HALF);
            for l in lines {
                p.line(l);
            }
            // A cross at the trigger: its time in every plot, its level in the
            // plot of its signal. Only the level is named in the legend.
            if let Some(y) = level {
                p.hline(
                    HLine::new(trigger_name.trim_end(), y)
                        .color(theme::strong())
                        .width(2.0)
                        .style(LineStyle::dashed_loose()),
                );
            }
            if triggered {
                p.vline(
                    VLine::new("", 0.0)
                        .color(theme::strong())
                        .width(2.0)
                        .style(LineStyle::dashed_loose()),
                );
            }
            if let Some((a, b)) = cursors {
                p.vline(VLine::new("", a).color(theme::strong()));
                p.vline(
                    VLine::new("", b)
                        .color(theme::soft())
                        .style(LineStyle::dashed_dense()),
                );
            }
        });
        let zeros: Vec<_> = here.iter().map(|(_, c, _)| c.address).collect();
        self.move_lines(ui, &response.response, &response.transform, index, &zeros);
        self.select_area(ui, &response.response, &response.transform, index, &here);
        self.shown_from = response.transform.bounds().min()[0];
        self.shown_to = response.transform.bounds().max()[0];
        // A strong border shows where each plot ends.
        ui.painter().rect_stroke(
            *response.transform.frame(),
            0.0,
            egui::Stroke::new(2.0, theme::border()),
            egui::StrokeKind::Outside,
        );
        self.zero_marks(ui, &response.transform, &zeros);
        self.readout(ui, &response.transform, picture, &here);
        let pos = ui.input(|i| i.pointer.latest_pos())?;
        (response.response.hovered() && response.transform.frame().contains(pos))
            .then(|| response.transform.value_from_position(pos).x)
    }

    /// Zooms into a rectangle drawn with the left button: in time for all plots,
    /// in height for the signals of this one.
    fn select_area(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        transform: &egui_plot::PlotTransform,
        index: usize,
        here: &[(usize, Channel, View)],
    ) {
        let primary = egui::PointerButton::Primary;
        if response.drag_started_by(primary) && self.drag.is_none() {
            self.area = ui.input(|i| i.pointer.press_origin()).map(|p| (p, index));
        }
        let Some((from, _)) = self.area.filter(|(_, plot)| *plot == index) else {
            return;
        };
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.area = None;
            return;
        }
        let Some(to) = ui.input(|i| i.pointer.latest_pos()) else {
            return;
        };
        let frame = *transform.frame();
        let mut rect = egui::Rect::from_two_pos(frame.clamp(from), frame.clamp(to));
        // A flat or narrow rectangle zooms in one direction only.
        const MIN: f32 = 12.0;
        let (wide, high) = (rect.width() >= MIN, rect.height() >= MIN);
        if !high {
            rect = egui::Rect::from_x_y_ranges(rect.x_range(), frame.y_range());
        } else if !wide {
            rect = egui::Rect::from_x_y_ranges(frame.x_range(), rect.y_range());
        }
        if wide || high {
            ui.painter().rect(
                rect,
                0.0,
                theme::shade(),
                egui::Stroke::new(1.0, theme::strong()),
                egui::StrokeKind::Inside,
            );
        }
        if !response.drag_stopped_by(primary) {
            return;
        }
        self.area = None;
        if !wide && !high {
            return;
        }
        let low = transform.value_from_position(rect.left_bottom());
        let up = transform.value_from_position(rect.right_top());
        if wide && up.x - low.x > 5e-4 {
            self.next_zoom = Some((low.x, up.x));
        }
        if high {
            for (_, c, v) in here {
                self.before_zoom.entry(c.address).or_insert(*v);
                let div = v.div * (up.y - low.y) / (2.0 * HALF);
                let bias = -v.to_value(f64::midpoint(low.y, up.y)) / div;
                self.set_view(
                    c.address,
                    View {
                        div,
                        bias,
                        auto: false,
                        ..*v
                    },
                );
            }
        }
        ui.ctx().request_repaint();
    }

    /// Whole time, and the heights from before the first rectangle.
    fn reset_zoom(&mut self) {
        self.refit = true;
        for (address, old) in std::mem::take(&mut self.before_zoom) {
            if let Some(v) = self.view(address) {
                let (div, bias, auto) = (old.div, old.bias, old.auto);
                self.set_view(
                    address,
                    View {
                        div,
                        bias,
                        auto,
                        ..v
                    },
                );
            }
        }
    }

    /// Dots and values where the mouse points, in every plot at the same time.
    fn readout(
        &self,
        ui: &egui::Ui,
        transform: &egui_plot::PlotTransform,
        picture: &[Sample],
        here: &[(usize, Channel, View)],
    ) {
        let Some(sample) = self.pointer.and_then(|t| nearest(picture.iter(), t)) else {
            return;
        };
        let frame = *transform.frame();
        let x = transform.position_from_point_x(sample.t);
        if !frame.x_range().contains(x) {
            return;
        }
        let painter = ui.painter().with_clip_rect(frame);
        let font = egui::FontId::monospace(12.0);
        let mut text = egui::text::LayoutJob::default();
        let mut line = |t: String, color| {
            text.append(&t, 0.0, egui::TextFormat::simple(font.clone(), color));
        };
        line(format!("{:.4} s", sample.t), theme::soft());
        for (i, c, v) in here {
            let value = sample.values[*i];
            let color = self.color(c.address);
            let y = transform.position_from_point_y(v.to_screen(value));
            painter.circle(
                egui::pos2(x, y),
                4.0,
                color,
                egui::Stroke::new(1.0, theme::contrast(255)),
            );
            let d = usize::from(c.decimals);
            let old = self.reference_of(c).and_then(|(r, k)| {
                let s = nearest(r.picture.iter(), sample.t)?;
                Some(format!(" (was {:.d$})", s.values[k]))
            });
            line(
                format!("\n{value:.d$}{}  {}", old.unwrap_or_default(), c.name),
                color,
            );
        }
        let galley = painter.layout_job(text);
        let size = galley.size() + egui::vec2(12.0, 8.0);
        // On the side of the pointer that has room.
        let left = if x + 12.0 + size.x < frame.right() {
            x + 12.0
        } else {
            x - 12.0 - size.x
        };
        let rect = egui::Rect::from_min_size(egui::pos2(left, frame.top() + 6.0), size);
        painter.rect_filled(rect, 4.0, theme::contrast(225));
        painter.galley(rect.min + egui::vec2(6.0, 4.0), galley, theme::strong());
    }

    /// Small arrows at the left edge where each signal has its zero.
    fn zero_marks(&self, ui: &egui::Ui, transform: &egui_plot::PlotTransform, addresses: &[u16]) {
        let left = transform.frame().left();
        for address in addresses {
            let y = self.handle_position(Handle::Zero(*address));
            if y.is_nan() {
                continue;
            }
            let y = transform.position_from_point_y(y);
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(left, y - 6.0),
                    egui::pos2(left + 11.0, y),
                    egui::pos2(left, y + 6.0),
                ],
                self.color(*address),
                egui::Stroke::new(1.0, theme::contrast(255)),
            ));
        }
    }

    /// Plot with the trigger level, if there is one.
    fn level_plot(&self) -> Option<usize> {
        let v = self.trigger_view().filter(|_| self.triggered())?;
        Some(self.plot_of(v))
    }

    /// Lets the pointer grab the trigger level and the cursors.
    fn move_lines(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        transform: &egui_plot::PlotTransform,
        index: usize,
        addresses: &[u16],
    ) {
        let pointer = ui.input(|i| i.pointer.latest_pos());
        if !ui.input(|i| i.pointer.primary_down()) {
            let found = pointer.filter(|_| response.hovered()).and_then(|pos| {
                let near = |h: &Handle| {
                    let at = self.handle_position(*h);
                    let distance = match h {
                        Handle::A | Handle::B => pos.x - transform.position_from_point_x(at),
                        Handle::Level | Handle::Zero(_) => {
                            pos.y - transform.position_from_point_y(at)
                        }
                    };
                    distance.abs() < GRAB
                };
                let zeros = addresses.iter().map(|a| Handle::Zero(*a));
                let at_edge = pos.x < transform.frame().left() + 14.0;
                zeros
                    .filter(|_| at_edge)
                    .chain([Handle::A, Handle::B])
                    .chain((self.level_plot() == Some(index)).then_some(Handle::Level))
                    .find(near)
            });
            self.hover = self.hover.or(found);
        } else if self.drag.is_none() && response.is_pointer_button_down_on() {
            self.drag = self.hover.map(|h| (h, index));
        }
        if let Some(h) = self.drag.map(|d| d.0).or(self.hover) {
            let icon = if matches!(h, Handle::Level | Handle::Zero(_)) {
                egui::CursorIcon::ResizeVertical
            } else {
                egui::CursorIcon::ResizeHorizontal
            };
            ui.ctx().set_cursor_icon(icon);
        }
        let (Some((h, plot)), Some(pos)) = (self.drag, pointer) else {
            return;
        };
        if plot != index {
            return;
        }
        let point = transform.value_from_position(pos);
        let origin = self.origin();
        match (h, self.cursors.as_mut()) {
            (Handle::Zero(address), _) => {
                if let Some(v) = self.view(address) {
                    let bias = (point.y.clamp(-HALF, HALF) * 20.0).round() / 20.0;
                    self.set_view(
                        address,
                        View {
                            bias,
                            auto: false,
                            ..v
                        },
                    );
                    self.active = address;
                }
            }
            (Handle::Level, _) => {
                let Some(v) = self.trigger_view() else { return };
                // Steps of a hundredth of a division, but no finer than 0.1.
                let step = (v.div / 100.0).max(0.1);
                let level = (v.to_value(point.y) / step).round() * step;
                let level = (level * 10.0).round() / 10.0;
                if self.is_fast() {
                    self.settings.fast.level = level;
                } else {
                    self.settings.level = level;
                }
            }
            (Handle::A, Some(c)) => c.0 = point.x + origin,
            (Handle::B, Some(c)) => c.1 = point.x + origin,
            _ => {}
        }
        ui.ctx().request_repaint();
    }

    /// Both cursors well inside the picture.
    fn fresh_cursors(&self, picture: &[Sample]) -> (f64, f64) {
        let (a, b) = match (picture.first(), picture.last()) {
            (Some(a), Some(b)) => (a.t, b.t),
            _ => (-self.settings.window, 0.0),
        };
        let at = |part: f64| self.origin() + a + (b - a) * part;
        (at(0.35), at(0.65))
    }

    /// How the picture differs from the reference, in numbers.
    fn comparison(&mut self, ui: &mut egui::Ui, picture: &[Sample], params: &ParamsTab) {
        let Some(r) = self.reference() else { return };
        let shown = (self.shown_from, self.shown_to);
        let time = compare::common(&r.picture, picture, shown);
        let mut remove = false;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong("Compared with the reference");
            if let Some((from, to)) = time {
                ui.weak(format!("from {from:.3} to {to:.3} s"))
                    .on_hover_text("Zoom in to compare only a part of the move");
            }
            remove = ui.small_button("Remove").clicked();
        });
        if r.trigger != self.made_with() {
            ui.colored_label(
                theme::warn(),
                format!(
                    "Made in another way, so the curves may not line up. Reference: {}",
                    r.trigger
                ),
            );
        }
        let changes = params.changes(&r.params, &self.picture_params);
        const SHOWN: usize = 3;
        if changes.is_empty() {
            ui.weak("Same parameters");
        } else {
            let more = match changes.len().saturating_sub(SHOWN) {
                0 => String::new(),
                n => format!("   and {n} more"),
            };
            let first = &changes[..changes.len().min(SHOWN)];
            ui.label(format!("{}{more}", first.join("   ")))
                .on_hover_text(changes.join("\n"));
        }
        let before = compare::measures(&r.columns);
        let rows: Vec<_> = compare::measures(self.columns())
            .into_iter()
            .filter_map(|m| {
                let old = before
                    .iter()
                    .find(|o| o.name == m.name && o.unit == m.unit)?;
                let sizes = (old.size(&r.picture, time?)?, m.size(picture, time?)?);
                Some((m, sizes))
            })
            .collect();
        if rows.is_empty() {
            ui.weak("Numbers need the position error, a torque, or speed command and feedback in both pictures");
        } else {
            egui::Grid::new("comparison_grid")
                .num_columns(7)
                .striped(true)
                .show(ui, |ui| {
                    for t in ["", "Peak before", "now", "", "RMS before", "now", ""] {
                        ui.strong(t);
                    }
                    ui.end_row();
                    for (m, (old, new)) in &rows {
                        ui.label(format!("{} [{}]", m.name, m.unit));
                        for (d, a, b) in [
                            (m.decimals, old.peak, new.peak),
                            (m.decimals + 1, old.rms, new.rms),
                        ] {
                            ui.monospace(format!("{a:.d$}"));
                            ui.monospace(format!("{b:.d$}"));
                            // Smaller is better for all of these.
                            let (text, color) = match compare::change(a, b) {
                                Some(c) if c <= -2.0 => (format!("{c:+.0} %"), theme::good()),
                                Some(c) if c >= 2.0 => (format!("{c:+.0} %"), theme::warn()),
                                Some(_) => ("same".into(), theme::soft()),
                                None => (String::new(), theme::soft()),
                            };
                            ui.colored_label(color, text);
                        }
                        ui.end_row();
                    }
                });
        }
        ui.add_space(4.0);
        if remove {
            self.reference = None;
            self.refit_scale = true;
        }
    }

    fn cursor_table(&mut self, ui: &mut egui::Ui, picture: &[Sample]) {
        let Some((a, b)) = self.cursors else { return };
        let (sa, sb) = (self.values_at(a), self.values_at(b));
        let origin = self.origin();
        let (a, b) = (a - origin, b - origin);
        ui.add_space(4.0);
        let dt = b - a;
        let frequency = if dt == 0.0 {
            String::new()
        } else {
            format!("   1/Δt = {:.2} Hz", 1.0 / dt.abs())
        };
        let shown = |t: f64| {
            picture.first().is_some_and(|s| t >= s.t) && picture.last().is_some_and(|s| t <= s.t)
        };
        ui.horizontal(|ui| {
            ui.monospace(format!(
                "A = {a:.4} s   B = {b:.4} s   Δt = {dt:.4} s{frequency}"
            ));
            if !(shown(a) && shown(b)) && ui.small_button("Bring into view").clicked() {
                self.cursors = Some(self.fresh_cursors(picture));
            }
        });
        let (Some(sa), Some(sb)) = (sa, sb) else {
            return;
        };
        // Two signals per row leave more room for the plots.
        egui::Grid::new("cursor_grid")
            .num_columns(8)
            .striped(true)
            .show(ui, |ui| {
                for _ in 0..self.columns().len().min(2) {
                    for t in ["Signal", "A", "B", "B − A"] {
                        ui.strong(t);
                    }
                }
                ui.end_row();
                for (i, c) in self.columns().iter().enumerate() {
                    let d = usize::from(c.decimals);
                    ui.colored_label(self.color(c.address), &c.name);
                    ui.monospace(format!("{:.d$}", sa[i]));
                    ui.monospace(format!("{:.d$}", sb[i]));
                    ui.monospace(format!("{:.d$}", sb[i] - sa[i]));
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        ui.add_space(4.0);
    }
}

/// Samples per second for a sample time in steps of 1/16 ms.
fn frequency(step: u16) -> String {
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

/// Sample closest in time, or nothing before the first and after the last one.
fn nearest<'a>(samples: impl Iterator<Item = &'a Sample>, t: f64) -> Option<&'a Sample> {
    let mut before: Option<&Sample> = None;
    for s in samples {
        if s.t >= t {
            return match before {
                Some(b) if t - b.t < s.t - t => Some(b),
                None if s.t > t => None,
                _ => Some(s),
            };
        }
        before = Some(s);
    }
    None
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
impl ScopeTab {
    /// Position of cursor A on the axis and the values it shows.
    pub fn test_cursor(&self) -> (f64, Vec<f64>) {
        let a = self.cursors.expect("cursors are on").0;
        (a - self.origin(), self.values_at(a).expect("data"))
    }

    pub fn test_ticked(&self) -> usize {
        self.settings.traces.len()
    }

    /// Number of channels and of those with a present value.
    pub fn test_listed(&self) -> (usize, usize) {
        let known = self.channels.iter().filter(|c| self.present(c).is_some());
        (self.channels.len(), known.count())
    }

    /// Left end of the time axis and time of the oldest sample.
    pub fn test_left_end(&self) -> (f64, f64) {
        let first = self.engine.buffer().next().expect("samples").t;
        (self.shown_from, first - self.origin())
    }

    pub fn test_pointer(&self) -> Option<f64> {
        self.pointer
    }

    /// Lowest and highest point of every shown signal on screen.
    pub fn test_extents(&self) -> Vec<(View, f64, f64)> {
        let picture = self.picture();
        self.columns()
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let v = self.view(c.address)?;
                let ys = || picture.iter().map(|s| v.to_screen(s.values[i]));
                Some((
                    v,
                    ys().fold(f64::INFINITY, f64::min),
                    ys().fold(f64::NEG_INFINITY, f64::max),
                ))
            })
            .collect()
    }

    pub fn test_fast(&mut self, slot: usize, level: f64) {
        self.settings.fast.trigger_slot = slot;
        self.settings.fast.level = level;
    }

    /// Signals on screen that have a reference.
    pub fn test_references(&self) -> usize {
        let columns = self.columns().iter();
        columns.filter(|c| self.reference_of(c).is_some()).count()
    }

    pub fn test_picture(&self) -> Vec<Sample> {
        self.picture()
    }

    pub fn test_window(&mut self, seconds: f64) {
        self.settings.window = seconds;
    }

    pub fn test_state(&self) -> (Mode, State) {
        (self.engine.mode, self.engine.state())
    }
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

    #[test]
    fn nearest_sample_only_inside_the_data() {
        let samples = [1.0, 2.0, 3.0].map(|t| Sample { t, values: vec![] });
        let at = |t| nearest(samples.iter(), t).map(|s| s.t);
        assert_eq!(
            [0.9, 1.0, 1.4, 1.6, 3.0, 3.1].map(at),
            [None, Some(1.0), Some(1.0), Some(2.0), Some(3.0), None]
        );
    }
}
