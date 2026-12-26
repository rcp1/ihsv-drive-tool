// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! The window: connection bar, tabs and everything they share.

#[cfg(test)]
mod demo;
mod params;
mod scope_view;
mod system_theme;
#[cfg(test)]
mod tests;
mod theme;

use crate::download;
use crate::model::{self, Alarm, Channel, DriveType, ParamFile};
use crate::sim::SimDrive;
use crate::worker::{Command, Event, SerialConfig, Worker};
use eframe::egui::{self, Color32, RichText};
use params::ParamsTab;
use scope_view::{ScopeSettings, ScopeTab};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

const SIMULATED: &str = "Simulated drive";
const AUTOMATIC: &str = "Automatic";
const BAUD_RATES: [u32; 7] = [9600, 19200, 38400, 57600, 115_200, 128_000, 256_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Tab {
    Parameters,
    Scope,
    Alarms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Parity {
    None,
    Even,
    Odd,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    vendor_dir: Option<PathBuf>,
    folders: Folders,
    drive: String,
    port: String,
    baud: u32,
    parity: Parity,
    slave: u8,
    /// Try the usual baud rates and parities when connecting.
    search: bool,
    connect_on_start: bool,
    tab: Tab,
    theme: egui::ThemePreference,
    hide_read_only: bool,
    hide_factory: bool,
    hide_reserved: bool,
    scope: ScopeSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            vendor_dir: None,
            folders: Folders::default(),
            drive: "513 V6".into(),
            port: AUTOMATIC.into(),
            baud: 57600,
            parity: Parity::Even,
            slave: 1,
            search: true,
            connect_on_start: false,
            tab: Tab::Parameters,
            theme: egui::ThemePreference::System,
            hide_read_only: true,
            hide_factory: true,
            hide_reserved: true,
            scope: ScopeSettings::default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    Down,
    Opening,
    Up,
}

/// What a finished file dialog is for.
enum Picked {
    VendorDir(PathBuf),
    OpenParams(PathBuf),
    CompareParams(PathBuf),
    SaveParams(PathBuf),
    SaveCsv(PathBuf),
    /// Not a dialog, but also comes from the background.
    Downloading(String),
    Downloaded(Result<PathBuf, String>),
}

/// Where the last files of each kind were, to start there again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Folders {
    params: Option<PathBuf>,
    csv: Option<PathBuf>,
}

/// Things the tabs use together.
struct Shared {
    commands: Sender<Command>,
    link: Link,
    status: String,
    is_error: bool,
    dialogs: Sender<Picked>,
    folders: Folders,
    ctx: egui::Context,
}

impl Shared {
    fn info(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.is_error = false;
    }

    fn error(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.is_error = true;
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Opens a file dialog in a folder without blocking the window.
    fn dialog(
        &self,
        folder: Option<PathBuf>,
        run: impl FnOnce(rfd::FileDialog) -> Option<PathBuf> + Send + 'static,
        wrap: fn(PathBuf) -> Picked,
    ) {
        let (tx, ctx) = (self.dialogs.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(folder) = folder.filter(|f| f.is_dir()) {
                dialog = dialog.set_directory(folder);
            }
            if let Some(path) = run(dialog) {
                let _ = tx.send(wrap(path));
                ctx.request_repaint();
            }
        });
    }
}

pub struct App {
    settings: Settings,
    shared: Shared,
    events: Receiver<Event>,
    picked: Receiver<Picked>,
    ports: Vec<String>,
    ports_checked: f64,
    show_options: bool,
    downloading: bool,
    /// Connect as soon as the ports are known. Only once, at the start.
    connect_now: bool,
    /// Whether the desktop asks for dark.
    system_dark: Arc<AtomicBool>,
    /// Firmware number of the connected drive.
    firmware: Option<u16>,
    types: Vec<DriveType>,
    alarms: Vec<Alarm>,
    alarm_filter: String,
    params: ParamsTab,
    scope: ScopeTab,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let ctx = cc.egui_ctx.clone();
        // Tests always look the same.
        let system_dark = if cfg!(test) {
            Arc::new(AtomicBool::new(true))
        } else {
            let ctx = ctx.clone();
            system_theme::watch(move || ctx.request_repaint())
        };
        let worker = Worker::spawn(move || ctx.request_repaint());
        let (dialogs, picked) = channel();
        let mut app = Self {
            shared: Shared {
                commands: worker.commands,
                link: Link::Down,
                status: "Not connected".into(),
                is_error: false,
                dialogs,
                folders: settings.folders.clone(),
                ctx: cc.egui_ctx.clone(),
            },
            events: worker.events,
            picked,
            ports: Vec::new(),
            ports_checked: f64::NEG_INFINITY,
            firmware: None,
            show_options: false,
            downloading: false,
            connect_now: settings.connect_on_start,
            system_dark,
            types: Vec::new(),
            alarms: Vec::new(),
            alarm_filter: String::new(),
            params: ParamsTab::default(),
            scope: ScopeTab::new(settings.scope.clone()),
            settings,
        };
        let dir = app
            .settings
            .vendor_dir
            .clone()
            .filter(|d| d.is_dir())
            .or_else(download::available);
        app.use_vendor_dir(dir);
        app
    }

    fn use_vendor_dir(&mut self, dir: Option<PathBuf>) {
        let Some(dir) = dir else { return };
        self.types = model::list_drive_types(&dir);
        if self.types.is_empty() {
            self.shared
                .error(format!("No JMC drive files found in {}", dir.display()));
            return;
        }
        self.settings.vendor_dir = Some(dir);
        if !self.types.iter().any(|t| t.label == self.settings.drive) {
            self.settings.drive = self.types[0].label.clone();
        }
        self.load_drive_type();
    }

    fn load_drive_type(&mut self) {
        let Some(t) = self
            .types
            .iter()
            .find(|t| t.label == self.settings.drive)
            .cloned()
        else {
            return;
        };
        let mut problems = Vec::new();
        let template = ParamFile::load_template(&t.params)
            .map_err(|e| problems.push(e))
            .ok();
        let channels = model::load_channels(&t.monitor).unwrap_or_else(|e| {
            problems.push(e);
            Vec::new()
        });
        self.alarms = model::load_alarms(&t.alarms).unwrap_or_else(|e| {
            problems.push(e);
            Vec::new()
        });
        self.params = ParamsTab::new(template);
        self.params.hide_read_only = self.settings.hide_read_only;
        self.params.hide_factory = self.settings.hide_factory;
        self.params.hide_reserved = self.settings.hide_reserved;
        // Not every family has a fast scope.
        let fast = model::load_fast_signals(&t.fast).unwrap_or_default();
        self.scope.set_channels(channels, fast);
        if problems.is_empty() {
            self.shared.info(format!("Drive type {} loaded", t.label));
        } else {
            self.shared.error(problems.join("; "));
        }
    }

    fn connect(&mut self) {
        let s = &self.settings;
        let port = match (s.port.as_str(), self.ports.as_slice()) {
            (AUTOMATIC, [only]) => only.clone(),
            (AUTOMATIC, []) => {
                self.shared.error(
                    "No serial adapter found. Plug it in, or take it back from the virtual machine",
                );
                return;
            }
            // Never talk to a device that may be something else.
            (AUTOMATIC, _) => {
                self.shared
                    .error("Several serial adapters found. Choose the one of the drive");
                return;
            }
            (chosen, _) => chosen.to_owned(),
        };
        let parity = match s.parity {
            Parity::None => serialport::Parity::None,
            Parity::Even => serialport::Parity::Even,
            Parity::Odd => serialport::Parity::Odd,
        };
        let command = if port == SIMULATED {
            Command::Attach(
                Box::new(SimDrive::new(self.params.simulated_registers())),
                1,
            )
        } else if s.search {
            // What worked last time first, then the order of JMC's program.
            let mut tries = vec![(s.baud, parity)];
            for baud in [57600, 9600, 115_200, 38400, 19200] {
                for parity in [serialport::Parity::Even, serialport::Parity::None] {
                    if !tries.contains(&(baud, parity)) {
                        tries.push((baud, parity));
                    }
                }
            }
            Command::Find {
                port: port.clone(),
                slave: s.slave,
                tries,
            }
        } else {
            Command::Connect(SerialConfig {
                port: port.clone(),
                baud: s.baud,
                parity,
                slave: s.slave,
            })
        };
        self.shared.link = Link::Opening;
        self.shared.info(format!("Opening {port} …"));
        self.shared.send(command);
    }

    /// The parameter table fits firmware V6. Warn before anything is written.
    fn wrong_type(&self) -> Option<String> {
        let firmware = self.firmware?;
        (self.settings.drive.starts_with("513 V6") && firmware / 100 != 6).then(|| {
            format!(
                "Firmware {firmware} does not look like {}. Check the drive type under Options before writing",
                friendly(&self.settings.drive)
            )
        })
    }

    fn handle_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Searching(text) => self.shared.info(text),
                Event::Found { baud, parity } => {
                    self.settings.baud = baud;
                    self.settings.parity = match parity {
                        serialport::Parity::None => Parity::None,
                        serialport::Parity::Even => Parity::Even,
                        serialport::Parity::Odd => Parity::Odd,
                    };
                }
                Event::Connected { firmware } => {
                    self.shared.link = Link::Up;
                    self.firmware = firmware;
                    self.params.start_session();
                    self.params.read_all(&mut self.shared);
                }
                Event::Disconnected => {
                    self.shared.link = Link::Down;
                    self.params.end_session();
                    self.scope.stopped();
                    if !self.shared.is_error {
                        self.shared.info("Not connected");
                    }
                }
                Event::Error(text) => {
                    self.scope.stopped();
                    self.shared.error(text);
                }
                Event::Sample(sample) => self.scope.push(sample),
                Event::Overview(values) => self.scope.set_overview(values),
                Event::Fast(progress) => self.scope.fast_progress(progress, &mut self.shared),
                other => self.params.handle(other, &mut self.shared),
            }
        }
        self.scope.note_params(&self.params);
        while let Ok(picked) = self.picked.try_recv() {
            let picked = match picked {
                Picked::Downloaded(result) => {
                    self.downloading = false;
                    match result {
                        Ok(dir) => Picked::VendorDir(dir),
                        Err(text) => {
                            self.shared.error(text);
                            continue;
                        }
                    }
                }
                other => other,
            };
            let folder = |p: &Path| p.parent().map(Path::to_owned);
            match &picked {
                Picked::OpenParams(p) | Picked::CompareParams(p) | Picked::SaveParams(p) => {
                    self.shared.folders.params = folder(p);
                }
                Picked::SaveCsv(p) => self.shared.folders.csv = folder(p),
                _ => {}
            }
            self.settings.folders = self.shared.folders.clone();
            match picked {
                Picked::VendorDir(_) if !self.can_change_type() => {
                    self.shared
                        .error("Disconnect and discard changes before changing the JMC folder");
                }
                Picked::VendorDir(dir) => match model::find_file_dir(&dir) {
                    Some(d) => self.use_vendor_dir(Some(d)),
                    None => self
                        .shared
                        .error(format!("No JMC drive files found in {}", dir.display())),
                },
                Picked::Downloading(text) => self.shared.info(text),
                Picked::Downloaded(_) => {}
                Picked::OpenParams(p) => self.params.open(&p, &mut self.shared),
                Picked::CompareParams(p) => self.params.compare_with(&p, &mut self.shared),
                Picked::SaveParams(p) => self.params.save(&p, &mut self.shared),
                Picked::SaveCsv(p) => self.scope.save_csv(&p, &mut self.shared),
            }
        }
    }

    /// Loading other drive definitions drops all values.
    fn can_change_type(&self) -> bool {
        self.shared.link == Link::Down && !self.params.has_edits()
    }

    fn refresh_ports(&mut self, now: f64) {
        if now - self.ports_checked < 2.0 {
            return;
        }
        self.ports_checked = now;
        self.ports = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.port_name)
            // Built-in ports without hardware would fill the list.
            .filter(|p| !p.contains("ttyS"))
            .collect();
        self.ports.sort();
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        self.refresh_ports(ui.input(|i| i.time));
        if std::mem::take(&mut self.connect_now) && self.params.is_loaded() {
            self.connect();
        }
        ui.horizontal(|ui| {
            for (tab, name) in [
                (Tab::Parameters, "Parameters"),
                (Tab::Scope, "Plot"),
                (Tab::Alarms, "Alarms"),
            ] {
                ui.selectable_value(&mut self.settings.tab, tab, RichText::new(name).size(15.0));
            }
            ui.separator();
            let down = self.shared.link == Link::Down;
            ui.add_enabled_ui(down, |ui| {
                egui::ComboBox::from_id_salt("port")
                    .width(130.0)
                    .selected_text(&self.settings.port)
                    .show_ui(ui, |ui| {
                        for p in [AUTOMATIC]
                            .into_iter()
                            .chain(self.ports.iter().map(String::as_str))
                            .chain([SIMULATED])
                        {
                            ui.selectable_value(&mut self.settings.port, p.to_owned(), p);
                        }
                    })
                    .response
                    .on_hover_text("Serial adapter of the drive");
            });
            match self.shared.link {
                Link::Down => {
                    let ready = self.params.is_loaded() && !self.params.has_edits();
                    if ui
                        .add_enabled(ready, theme::primary("Connect"))
                        .on_disabled_hover_text(
                            "Load the JMC drive files and discard changes first",
                        )
                        .clicked()
                    {
                        self.connect();
                    }
                }
                Link::Opening => {
                    ui.spinner();
                }
                Link::Up => {
                    if ui.button("Disconnect").clicked() {
                        self.shared.info("Not connected");
                        self.shared.send(Command::Disconnect);
                    }
                }
            }
            ui.checkbox(&mut self.settings.connect_on_start, "Connect on start")
                .on_hover_text("Connect to the chosen port when this program starts");
            ui.add_enabled_ui(down, |ui| {
                let button = ui.selectable_label(self.show_options && down, "Options");
                if button.clicked() {
                    self.show_options = !self.show_options;
                }
                self.show_options &= down;
                if !self.show_options {
                    return;
                }
                // A window, not a menu: a menu closes as soon as one of the
                // lists in it opens.
                if ui.input(|i| i.key_pressed(egui::Key::Escape))
                    && !egui::Popup::is_any_open(ui.ctx())
                {
                    self.show_options = false;
                }
                let mut open = true;
                egui::Window::new("Connection options")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .fixed_pos(button.rect.left_bottom() + egui::vec2(0.0, 8.0))
                    .show(ui.ctx(), |ui| self.connection_options(ui));
                self.show_options &= open;
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut help = "JMC's drive definitions".to_owned();
                if let Some(folder) = &self.settings.vendor_dir {
                    help += &format!("\nNow: {}", folder.display());
                }
                ui.add_enabled_ui(self.can_change_type() && !self.downloading, |ui| {
                    ui.menu_button("JMC files", |ui| self.choose_vendor_dir(ui))
                        .response
                        .on_disabled_hover_text(format!(
                            "{help}\nDisconnect and discard changes to choose others"
                        ))
                        .on_hover_text(help);
                });
                use egui::ThemePreference::{Dark, Light, System};
                egui::ComboBox::from_id_salt("theme")
                    .width(70.0)
                    .selected_text(format!("{:?}", self.settings.theme))
                    .show_ui(ui, |ui| {
                        for t in [System, Light, Dark] {
                            ui.selectable_value(&mut self.settings.theme, t, format!("{t:?}"));
                        }
                    })
                    .response
                    .on_hover_text("Light or dark. System follows the desktop's setting");
            });
        });
    }

    /// The two ways to get JMC's drive definitions.
    fn choose_vendor_dir(&mut self, ui: &mut egui::Ui) {
        if ui
            .button(format!("Download from {}", download::SOURCE))
            .on_hover_text(format!(
                "Gets JMC's program (38 MB) and keeps only its drive definitions\n{}",
                download::URL
            ))
            .clicked()
        {
            self.download();
        }
        if ui
            .button("Choose folder…")
            .on_hover_text("If you already have JMC's program")
            .clicked()
        {
            self.shared.dialog(
                self.settings.vendor_dir.clone(),
                |d| d.set_title("Folder of the JMC program").pick_folder(),
                Picked::VendorDir,
            );
        }
    }

    fn download(&mut self) {
        let Some(target) = download::folder() else {
            self.shared.error("No folder to save the JMC files in");
            return;
        };
        self.downloading = true;
        self.shared
            .info(format!("Downloading from {} …", download::SOURCE));
        let (tx, ctx) = (self.shared.dialogs.clone(), self.shared.ctx.clone());
        std::thread::spawn(move || {
            let mut shown = 0;
            let result = download::fetch(&target, |bytes, size| {
                let mb = bytes / 1_000_000;
                if mb == shown {
                    return;
                }
                shown = mb;
                let all = size.map_or(String::new(), |s| format!(" of {}", s / 1_000_000));
                let _ = tx.send(Picked::Downloading(format!(
                    "Downloading JMC files, {mb}{all} MB"
                )));
                ctx.request_repaint();
            });
            let _ = tx.send(Picked::Downloaded(result));
            ctx.request_repaint();
        });
    }

    /// Everything that Connect normally finds out or that rarely changes.
    fn connection_options(&mut self, ui: &mut egui::Ui) {
        let mut drive_changed = false;
        egui::Grid::new("connection").num_columns(2).show(ui, |ui| {
            ui.label("Drive type");
            ui.add_enabled_ui(!self.params.has_edits(), |ui| {
                egui::ComboBox::from_id_salt("drive")
                    .width(190.0)
                    .selected_text(friendly(&self.settings.drive))
                    .show_ui(ui, |ui| {
                        for t in &self.types {
                            drive_changed |= ui
                                .selectable_value(
                                    &mut self.settings.drive,
                                    t.label.clone(),
                                    friendly(&t.label),
                                )
                                .changed();
                        }
                    })
                    .response
                    .on_disabled_hover_text("Discard changes to switch the drive type");
            });
            ui.end_row();
            ui.label("Slave address");
            ui.add(egui::DragValue::new(&mut self.settings.slave).range(1..=247));
            ui.end_row();
            ui.label("Baud and parity");
            ui.checkbox(&mut self.settings.search, "Find automatically");
            ui.end_row();
            if !self.settings.search {
                ui.label("");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("baud")
                        .width(72.0)
                        .selected_text(self.settings.baud.to_string())
                        .show_ui(ui, |ui| {
                            for b in BAUD_RATES {
                                ui.selectable_value(&mut self.settings.baud, b, b.to_string());
                            }
                        });
                    egui::ComboBox::from_id_salt("parity")
                        .width(64.0)
                        .selected_text(format!("{:?}", self.settings.parity))
                        .show_ui(ui, |ui| {
                            for p in [Parity::None, Parity::Even, Parity::Odd] {
                                ui.selectable_value(&mut self.settings.parity, p, format!("{p:?}"));
                            }
                        });
                });
                ui.end_row();
            }
        });
        if drive_changed {
            self.load_drive_type();
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (color, text) = match self.shared.link {
                Link::Up if self.settings.port == SIMULATED => {
                    (theme::warn(), "Simulation, no real drive")
                }
                Link::Up => (theme::good(), "Connected"),
                Link::Opening => (theme::warn(), "Opening"),
                Link::Down => (Color32::GRAY, "Offline"),
            };
            ui.colored_label(color, format!("● {text}"));
            ui.separator();
            ui.label(friendly(&self.settings.drive));
            if self.shared.link == Link::Up {
                if let Some(firmware) = self.firmware {
                    ui.label(format!("firmware {firmware}"));
                }
                if let Some(text) = self.wrong_type() {
                    ui.colored_label(theme::bad(), text);
                }
            }
            ui.separator();
            let status = RichText::new(&self.shared.status);
            ui.label(if self.shared.is_error {
                status.color(theme::bad())
            } else {
                status
            });
        });
    }

    fn alarms_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.alarm_filter)
                    .hint_text("Search code or text")
                    .desired_width(260.0),
            );
            ui.weak(
                "Reference list. This program cannot read the active alarm from the drive yet.",
            );
        });
        ui.add_space(6.0);
        let needle = self.alarm_filter.to_lowercase();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for a in &self.alarms {
                    let hit = [&a.code, &a.title, &a.reason]
                        .iter()
                        .any(|t| t.to_lowercase().contains(&needle));
                    if !hit {
                        continue;
                    }
                    egui::CollapsingHeader::new(format!("{}   {}", a.code, a.title))
                        .id_salt(&a.code)
                        .show(ui, |ui| {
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
                        });
                }
            });
    }
}

/// JMC's family numbers mean nothing to most people.
fn friendly(label: &str) -> String {
    let (family, rest) = label.split_once(' ').unwrap_or((label, ""));
    let name = match family {
        "512" => "JAND / JASD / MCAC servo",
        "513" if rest == "V6 5" => return "iHSV V6.5".into(),
        "513" => "iHSV",
        _ => return label.into(),
    };
    format!("{name} {rest}").trim_end().to_owned()
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dark = self.system_dark.load(Ordering::Relaxed);
        ctx.options_mut(|o| {
            o.theme_preference = self.settings.theme;
            // Used for "System" where the window library does not know it.
            o.fallback_theme = if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            };
        });
        theme::follow(&ctx);
        self.handle_events();
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.types.is_empty() {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(120.0);
                    ui.heading("JMC drive files needed");
                    ui.label("They describe the parameters of each drive and are part of JMC's own program.");
                    ui.add_space(12.0);
                    if self.downloading {
                        ui.spinner();
                    } else {
                        self.choose_vendor_dir(ui);
                    }
                });
            });
            return;
        }
        let listed = self.settings.tab == Tab::Scope && self.shared.link == Link::Up;
        self.scope.request_overview(listed, &self.shared);
        match self.settings.tab {
            Tab::Parameters => {
                self.params.ui(ui, &mut self.shared);
                self.settings.hide_read_only = self.params.hide_read_only;
                self.settings.hide_factory = self.params.hide_factory;
                self.settings.hide_reserved = self.params.hide_reserved;
            }
            Tab::Scope => self.scope.ui(ui, &mut self.shared, &self.params),
            Tab::Alarms => {
                egui::CentralPanel::default().show(ui, |ui| self.alarms_tab(ui));
            }
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.scope = self.scope.settings.clone();
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}

fn channel_label(c: &Channel) -> String {
    if c.unit.is_empty() || c.unit == "---" {
        c.name.clone()
    } else {
        format!("{} [{}]", c.name, c.unit)
    }
}
