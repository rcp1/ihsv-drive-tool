// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Scope with live values or with the fast captures of the drive.

mod comparison;
mod controls;
mod plots;

use super::params::ParamsTab;
use super::{Link, Picked, Shared, channel_label, theme};
use crate::fast::{self, Progress};
use crate::model::{Channel, FastSignal};
use crate::scope::{Edge, HISTORY, Mode, Sample, Scope, State, Trigger, to_csv};
use crate::view::{self, Extent, HALF, Quantity, View};
use crate::worker::Command;
use controls::frequency;
use eframe::egui::{self, Color32, RichText};
use egui_plot::{HLine, Line, LineStyle, Plot, PlotPoints, VLine};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

/// Position, speed and torque of the 512 and 513 families: command, feedback
/// and position error.
const STANDARD: [u16; 7] = [0x0834, 0x0836, 0x0838, 0x0841, 0x0842, 0x0843, 0x0844];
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
            let edge = edge(s.rising);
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

    fn view_mut(&mut self, address: u16) -> Option<&mut View> {
        if self.is_fast() {
            self.settings.fast.views.get_mut(usize::from(address))
        } else {
            self.settings.traces.get_mut(&address)
        }
    }

    /// Key of the triggering signal.
    fn trigger_address(&self) -> u16 {
        if self.is_fast() {
            self.settings.fast.trigger_slot as u16
        } else {
            self.settings.trigger_address
        }
    }

    fn trigger_view(&self) -> Option<View> {
        self.view(self.trigger_address())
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
                if (self.refit_scale || !alike || change(&e.key))
                    && let Some(v) = self.view_mut(*address)
                {
                    (v.div, v.bias) = (*div, *bias);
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

    /// Recorded time that is shown as 0 on the time axis.
    fn origin(&self) -> f64 {
        if self.triggered() {
            return 0.0;
        }
        self.engine.buffer().last().map_or(0.0, |s| s.t)
    }

    /// Samples on screen: time relative to the trigger, or to now when rolling.
    fn picture(&self) -> Vec<Sample> {
        if self.is_fast() {
            return self.fast_picture.clone();
        }
        if self.triggered() {
            return self.engine.capture().to_vec();
        }
        let end = self.origin();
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
            self.plots(ui, &picture);
        });
    }
}

fn edge(rising: bool) -> Edge {
    if rising { Edge::Rising } else { Edge::Falling }
}

#[cfg(test)]
impl ScopeTab {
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
