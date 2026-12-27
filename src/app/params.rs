// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Parameter table: read, stage changes, compare, write with confirmation.

use super::{Link, Picked, Shared, theme};
use crate::backup;
use crate::model::{Param, ParamFile};
use crate::worker::{Command, Event};
use eframe::egui::{self, RichText, TextEdit};
use egui_extras::{Column, TableBuilder};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq, Default)]
enum Source {
    #[default]
    Empty,
    Drive,
    File(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Show {
    #[default]
    All,
    Changed,
    Different,
    NotDefault,
}

/// The copy of the drive's parameters that must exist before writing.
#[derive(Default)]
enum Backup {
    /// The simulated drive has nothing to lose.
    #[default]
    NotNeeded,
    /// Why there is none yet.
    Missing(String),
    Saved(PathBuf),
}

struct Comparison {
    name: String,
    /// The user wants the drive to get these values back.
    restore: bool,
    values: Vec<Option<i32>>,
}

#[derive(Default)]
pub struct ParamsTab {
    file: Option<ParamFile>,
    by_address: HashMap<u16, usize>,
    source: Source,
    /// The opened file. Saving keeps its text and changes edited values only.
    opened: Option<ParamFile>,
    values: Vec<Option<i32>>,
    /// Registers the drive refused to read.
    refused: HashSet<u16>,
    /// Text typed by the user, by parameter index.
    edits: BTreeMap<usize, String>,
    comparison: Option<Comparison>,
    selected: Option<usize>,
    filter: String,
    group: Option<String>,
    show: Show,
    unlocked: bool,
    /// The question before unlocking is open.
    ask_unlock: bool,
    /// The user accepted the risk of the changes in the open dialog.
    risk_accepted: bool,
    /// Saved with the program settings.
    pub hide_read_only: bool,
    pub hide_factory: bool,
    pub hide_reserved: bool,
    confirm: bool,
    progress: Option<(usize, usize)>,
    writing: bool,
    /// Written since the last confirmation.
    written: Vec<usize>,
    /// Values before the drive was asked what else the writing changed.
    before_check: Option<Vec<Option<i32>>>,
    /// Written parameters that need a power cycle.
    restart_needed: Vec<String>,
    backup: Backup,
    backup_folder: Option<PathBuf>,
}

fn needs_restart(p: &Param) -> bool {
    let e = p.effective.to_lowercase();
    ["power on", "reboot", "re power", "repower"]
        .iter()
        .any(|t| e.contains(t))
}

/// Changing these can end the connection.
fn affects_link(p: &Param) -> bool {
    matches!(p.code.as_str(), "P00-21" | "P00-23")
}

impl ParamsTab {
    pub fn new(file: Option<ParamFile>) -> Self {
        let params = file.as_ref().map_or(&[][..], |f| &f.params);
        Self {
            by_address: params
                .iter()
                .enumerate()
                .map(|(i, p)| (p.address, i))
                .collect(),
            values: vec![None; params.len()],
            file,
            ..Default::default()
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.file.is_some()
    }

    /// Raw values the drive holds now, to be compared later.
    pub fn snapshot(&self) -> Vec<Option<i32>> {
        if self.source == Source::Drive {
            self.values.clone()
        } else {
            Vec::new()
        }
    }

    /// Settings that differ between two snapshots, as text.
    pub fn changes(&self, before: &[Option<i32>], now: &[Option<i32>]) -> Vec<String> {
        let pairs = self.params().iter().zip(before.iter().zip(now));
        pairs
            .filter(|(p, _)| !p.read_only && !p.unused)
            .filter_map(|(p, (a, b))| {
                let (a, b) = ((*a)?, (*b)?);
                (a != b)
                    .then(|| format!("{} {}: {} → {}", p.code, p.name, p.format(a), p.format(b)))
            })
            .collect()
    }

    pub fn has_edits(&self) -> bool {
        !self.edits.is_empty()
    }

    fn params(&self) -> &[Param] {
        self.file.as_ref().map_or(&[], |f| &f.params)
    }

    fn locked(&self, p: &Param) -> bool {
        p.read_only || p.unused || (p.authority > 0 && !self.unlocked)
    }

    pub fn simulated_registers(&self) -> Vec<(u16, u16)> {
        self.params()
            .iter()
            .filter_map(|p| {
                // Like a real drive: an unused entry returns its own number.
                let value = p.unused.then_some(p.address);
                Some((p.address, value.or(p.encode(p.file_value?).ok())?))
            })
            .collect()
    }

    /// A real drive needs a backup before anything is written.
    pub fn start_session(&mut self, real: bool, backup_folder: Option<PathBuf>) {
        self.backup_folder = backup_folder;
        self.backup = if real {
            Backup::Missing("read all parameters first".into())
        } else {
            Backup::NotNeeded
        };
        if self.comparison.as_ref().is_some_and(|c| c.restore) {
            self.end_comparison();
        }
        self.source = Source::Drive;
        self.unlocked = false;
        self.opened = None;
        self.values.fill(None);
        self.edits.clear();
        self.refused.clear();
        self.restart_needed.clear();
    }

    pub fn end_session(&mut self) {
        self.progress = None;
        self.writing = false;
        self.confirm = false;
        self.written.clear();
        self.before_check = None;
    }

    pub fn read_all(&mut self, shared: &mut Shared) {
        // Unused entries only return their own number.
        let used = self.params().iter().filter(|p| !p.unused);
        let addresses: Vec<u16> = used.map(|p| p.address).collect();
        self.refused.clear();
        // Old numbers must not pass as fresh ones if the read stops halfway.
        self.values.fill(None);
        self.progress = Some((0, addresses.len()));
        shared.send(Command::Read(addresses));
    }

    /// Whether a file holds everything that could be changed in the drive.
    fn is_backup(&self, file: &ParamFile) -> bool {
        let theirs = self.aligned(file);
        let all = self.params().iter().zip(self.values.iter().zip(&theirs));
        all.into_iter()
            .filter(|(p, (now, _))| !p.read_only && !p.unused && now.is_some())
            .all(|(_, (now, saved))| now == saved)
    }

    /// Saves the values just read, unless there is such a file already.
    fn back_up(&self) -> Result<PathBuf, String> {
        let folder = self.backup_folder.as_ref().ok_or("no folder for it")?;
        let holds = |path: &Path| self.load_matching(path).is_ok_and(|f| self.is_backup(&f));
        if let Some(path) = backup::list(folder).into_iter().find(|p| holds(p)) {
            return Ok(path);
        }
        let file = self.file.as_ref().ok_or("no drive type loaded")?;
        let version = file.version.as_deref().unwrap_or("");
        let name = format!("{} {version}", file.machine);
        let path = backup::save(folder, name.trim_end(), &file.with_values(&self.values))?;
        if !holds(&path) {
            return Err(format!("{} is not readable", path.display()));
        }
        Ok(path)
    }

    /// Codes for a message, not too many.
    fn codes(&self, of: &[usize]) -> String {
        const MOST: usize = 5;
        let codes: Vec<_> = of
            .iter()
            .take(MOST)
            .map(|&i| self.params()[i].code.as_str())
            .collect();
        let more = match of.len().saturating_sub(MOST) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        codes.join(", ") + &more
    }

    /// Parameters the drive may change when these are written, such as the gains
    /// that follow the rigidity level. JMC's descriptions name them.
    fn related(&self, written: &[usize]) -> Vec<usize> {
        let mut found = HashSet::new();
        for p in self.params() {
            let named = |q: &Param| q.code == p.code || p.description.contains(&q.code);
            if written.iter().any(|&i| named(&self.params()[i])) {
                found.extend((0..self.params().len()).filter(|&i| named(&self.params()[i])));
            }
        }
        found.retain(|i| !written.contains(i) && !self.params()[*i].unused);
        let mut found: Vec<_> = found.into_iter().collect();
        found.sort_unstable();
        found
    }

    /// The worker has read back what it wrote; this reads what may have changed
    /// with it. Everything would interrupt a running plot for too long.
    fn check_related(&mut self, shared: &mut Shared) {
        let related = self.related(&self.written);
        self.before_check = Some(self.values.clone());
        for &i in &related {
            // Old numbers must not pass as fresh ones if the read fails.
            self.values[i] = None;
            let address = self.params()[i].address;
            self.refused.remove(&address);
        }
        if related.is_empty() {
            self.report_written(shared);
        } else {
            let addresses = related.iter().map(|&i| self.params()[i].address);
            shared.send(Command::Read(addresses.collect()));
        }
    }

    fn report_written(&mut self, shared: &mut Shared) {
        let before = self.before_check.take().unwrap_or_default();
        let written = std::mem::take(&mut self.written);
        if shared.is_error {
            return;
        }
        let list = |of: Vec<usize>| match of.len() {
            1..=4 => {
                let codes: Vec<_> = of.iter().map(|&i| self.params()[i].code.as_str()).collect();
                codes.join(", ")
            }
            n => count(n, "parameter"),
        };
        let also: Vec<_> = (0..before.len())
            .filter(|&i| before[i] != self.values[i])
            .collect();
        let mut text = format!("{} written and checked", list(written));
        if !also.is_empty() {
            text += &format!(". The drive also changed {}", list(also));
        }
        text += &self.restart_hint();
        if self.comparison.as_ref().is_some_and(|c| c.restore) {
            // Some values change others, so the first round may not be enough.
            let (staged, notes) = self.stage_different();
            text += &match staged {
                0 => format!(". Backup restored{notes}"),
                n => format!(
                    ". {} of the backup {} again. Write once more{notes}",
                    count(n, "value"),
                    if n == 1 { "differs" } else { "differ" }
                ),
            };
        }
        shared.info(text);
    }

    fn restart_hint(&self) -> String {
        if self.restart_needed.is_empty() {
            return String::new();
        }
        let codes = self.restart_needed.join(", ");
        format!(". Switch the drive off and on to use {codes}")
    }

    fn used_count(&self) -> usize {
        self.params().iter().filter(|p| !p.unused).count()
    }

    pub fn handle(&mut self, event: Event, shared: &mut Shared) {
        match event {
            Event::Values(values) => {
                for (address, word) in values {
                    if let Some(&i) = self.by_address.get(&address) {
                        let p = &self.params()[i];
                        // A drive returns the register number for entries it
                        // lacks. Ordinary settings may really have that value.
                        if p.authority > 1 && word == address {
                            self.refused.insert(address);
                        } else {
                            self.values[i] = Some(p.decode(word));
                        }
                    }
                }
            }
            Event::Progress(done, total) => self.progress = Some((done, total)),
            Event::ReadDone { failed } => {
                self.progress = None;
                self.refused.extend(failed.iter().map(|f| f.0));
                let missing = self.refused.len();
                let read = self.values.iter().flatten().count();
                if read + missing < self.used_count() {
                    // The worker already explained why it stopped.
                    if !shared.is_error {
                        shared.error("Reading stopped early");
                    }
                } else if self.before_check.is_some() {
                    self.report_written(shared);
                } else if !shared.is_error {
                    let mut text = format!("{read} parameters read");
                    if missing > 0 {
                        text += &format!(", {missing} not available on this drive");
                    }
                    text += &self.restart_hint();
                    if !matches!(self.backup, Backup::NotNeeded) {
                        match self.back_up() {
                            Ok(path) => self.backup = Backup::Saved(path),
                            Err(e) => {
                                shared.error(format!(
                                    "{text}, but there is no backup, so writing is blocked: {e}"
                                ));
                                self.backup = Backup::Missing(e);
                                return;
                            }
                        }
                    }
                    shared.info(text);
                }
            }
            Event::Written(address, _) => {
                if let Some(&i) = self.by_address.get(&address) {
                    self.written.push(i);
                    self.edits.remove(&i);
                    let p = &self.params()[i];
                    if needs_restart(p) && !self.restart_needed.contains(&p.code) {
                        let code = p.code.clone();
                        self.restart_needed.push(code);
                    }
                }
            }
            Event::WriteDone { error } => {
                self.writing = false;
                if let Some(e) = error {
                    shared.error(format!("Writing stopped at {}", self.name_register(&e)));
                }
                self.check_related(shared);
            }
            _ => {}
        }
    }

    /// Replaces "register 0x00CB" with the parameter code.
    fn name_register(&self, text: &str) -> String {
        self.params()
            .iter()
            .find_map(|p| {
                let register = format!("register 0x{:04X}", p.address);
                text.contains(&register)
                    .then(|| text.replace(&register, &p.code))
            })
            .unwrap_or_else(|| text.to_owned())
    }

    fn load_matching(&self, path: &Path) -> Result<ParamFile, String> {
        let file = ParamFile::load(path)?;
        let own = self.file.as_ref().ok_or("no drive type loaded")?;
        if file.machine != own.machine {
            return Err(format!(
                "{} is for drive family {}, not {}",
                path.display(),
                file.machine,
                own.machine
            ));
        }
        Ok(file)
    }

    /// Values of another file in the order of our own list.
    fn aligned(&self, other: &ParamFile) -> Vec<Option<i32>> {
        let theirs: HashMap<_, _> = other
            .params
            .iter()
            .map(|p| ((p.address, p.decimals), p))
            .collect();
        self.params()
            .iter()
            .map(|p| {
                let same = theirs.get(&(p.address, p.decimals));
                if let Some(o) = same.filter(|o| o.code == p.code) {
                    return o.file_value;
                }
                // Older files count some values in other steps, so a 5 could
                // mean 5 or 0.5. Only 0 is always 0.
                let other = other
                    .params
                    .iter()
                    .find(|o| o.address == p.address && o.code == p.code)?;
                other.file_value.filter(|v| *v == 0)
            })
            .collect()
    }

    pub fn open(&mut self, path: &Path, shared: &mut Shared) {
        if shared.link != Link::Down || self.has_edits() {
            shared.error("Disconnect and discard changes before opening a file");
            return;
        }
        match self.load_matching(path) {
            Ok(f) => {
                self.values = self.aligned(&f);
                self.source = Source::File(file_name(path));
                self.opened = Some(f);
                let missing: Vec<_> = self
                    .params()
                    .iter()
                    .zip(&self.values)
                    .enumerate()
                    .filter(|(_, (p, v))| v.is_none() && !p.unused)
                    .map(|(i, _)| i)
                    .collect();
                if missing.is_empty() {
                    shared.info(format!("Opened {}", path.display()));
                } else {
                    shared.error(format!(
                        "Opened {}. No usable value for {}",
                        path.display(),
                        self.codes(&missing)
                    ));
                }
            }
            Err(e) => shared.error(e),
        }
    }

    pub fn compare_with(&mut self, path: &Path, shared: &mut Shared) {
        match self.load_matching(path) {
            Ok(f) => {
                self.comparison = Some(Comparison {
                    name: file_name(path),
                    restore: false,
                    values: self.aligned(&f),
                });
                self.show = Show::Different;
                shared.info(format!(
                    "{} differences to {}",
                    self.differences().count(),
                    file_name(path)
                ));
            }
            Err(e) => shared.error(e),
        }
    }

    fn differences(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.values.len()).filter(|&i| self.differs(i))
    }

    fn differs(&self, i: usize) -> bool {
        let other = self.comparison.as_ref().and_then(|c| c.values[i]);
        matches!((self.values[i], other), (Some(a), Some(b)) if a != b)
    }

    /// Stages the values of the comparison and names those left out.
    fn stage_different(&mut self) -> (usize, String) {
        let (mut staged, mut locked, mut link, mut bad) = (0, Vec::new(), Vec::new(), Vec::new());
        for i in self.differences().collect::<Vec<_>>() {
            let p = &self.params()[i];
            let Some(value) = self.comparison.as_ref().and_then(|c| c.values[i]) else {
                continue;
            };
            if p.read_only || p.unused {
                continue;
            }
            let text = p.format(value);
            if affects_link(p) {
                link.push(i);
            } else if self.locked(p) {
                locked.push(i);
            } else if p.parse_checked(&text).is_err() {
                bad.push(i);
            } else {
                self.edits.insert(i, text);
                staged += 1;
            }
        }
        let mut notes = String::new();
        for (of, why) in [
            (locked, "Locked motor or factory data differs"),
            (link, "Left out, would end the connection"),
            (bad, "Left out, outside JMC's limits"),
        ] {
            if !of.is_empty() {
                notes += &format!(". {why}: {}", self.codes(&of));
            }
        }
        (staged, notes)
    }

    fn stage_comparison(&mut self, shared: &mut Shared) {
        let (staged, notes) = self.stage_different();
        shared.info(format!(
            "{} staged, nothing is written yet{notes}",
            count(staged, "value")
        ));
    }

    /// Stages a backup. The user still checks and writes the values.
    fn restore(&mut self, path: &Path, shared: &mut Shared) {
        self.compare_with(path, shared);
        if shared.is_error {
            return;
        }
        if let Some(c) = &mut self.comparison {
            c.restore = true;
        }
        self.stage_comparison(shared);
    }

    fn end_comparison(&mut self) {
        self.comparison = None;
        self.show = Show::All;
    }

    /// Why there is no complete set of values, if so.
    fn incomplete(&self) -> Option<String> {
        let missing = self
            .params()
            .iter()
            .zip(&self.values)
            .filter(|(p, v)| v.is_none() && !p.unused && !self.refused.contains(&p.address))
            .count();
        (missing > 0).then(|| format!("{missing} values are missing. Read all parameters first"))
    }

    pub fn save(&mut self, path: &Path, shared: &mut Shared) {
        let result = if self.opened.is_some() {
            self.save_opened(path)
        } else {
            self.save_drive(path)
        };
        match result {
            Ok(text) => shared.info(text),
            Err(text) => shared.error(text),
        }
    }

    /// Saves an opened file with the edits. Everything else stays as it was.
    fn save_opened(&mut self, path: &Path) -> Result<String, String> {
        let mut edited = HashMap::new();
        for (i, text) in &self.edits {
            edited.insert(*i, self.params()[*i].parse_checked(text)?);
        }
        let file = self.opened.as_ref().ok_or("no file is open")?;
        for i in edited.keys() {
            let p = &self.params()[*i];
            let fits =
                |o: &Param| (o.address, o.decimals, &o.code) == (p.address, p.decimals, &p.code);
            if !file.params.iter().any(fits) {
                return Err(format!(
                    "Not saved: this older file cannot hold a new value for {}. Undo that change",
                    p.code
                ));
            }
        }
        let values: Vec<_> = file
            .params
            .iter()
            .map(|p| edited.get(self.by_address.get(&p.address)?).copied())
            .collect();
        let text = file.with_values(&values);
        let saved = ParamFile::parse(text.clone())?;
        write_file(path, &text)?;
        self.values = self.aligned(&saved);
        self.opened = Some(saved);
        self.edits.clear();
        self.source = Source::File(file_name(path));
        Ok(format!("Saved {}", path.display()))
    }

    /// Saves what the drive holds, without unwritten changes.
    fn save_drive(&self, path: &Path) -> Result<String, String> {
        if let Some(why) = self.incomplete() {
            return Err(why);
        }
        let file = self.file.as_ref().ok_or("no drive type loaded")?;
        write_file(path, &file.with_values(&self.values))?;
        let missing: Vec<_> = self
            .params()
            .iter()
            .filter(|p| self.refused.contains(&p.address))
            .map(|p| p.code.as_str())
            .collect();
        if !missing.is_empty() {
            return Ok(format!(
                "Saved {}. The drive does not have {} of the values; the file keeps JMC's examples there",
                path.display(),
                missing.len()
            ));
        }
        Ok(format!("Saved {}", path.display()))
    }

    /// Rows to show, and how many matching rows the hide options remove.
    fn visible(&self) -> (Vec<usize>, usize) {
        let needle = self.filter.to_lowercase();
        let (hidden, rows): (Vec<_>, Vec<_>) = self
            .params()
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                let shown = match self.show {
                    Show::All => true,
                    Show::Changed => self.edits.contains_key(i),
                    Show::Different => self.differs(*i),
                    Show::NotDefault => {
                        let default = crate::model::parse_scaled(&p.default, p.decimals).ok();
                        matches!((self.values[*i], default), (Some(a), Some(b)) if a != b)
                    }
                };
                shown
                    && self.group.as_ref().is_none_or(|g| *g == p.group)
                    && (needle.is_empty()
                        || p.code.to_lowercase().contains(&needle)
                        || p.name.to_lowercase().contains(&needle))
            })
            .partition(|(_, p)| {
                (p.read_only && self.hide_read_only)
                    || (p.authority > 0 && self.hide_factory)
                    || (p.unused && self.hide_reserved)
            });
        (rows.into_iter().map(|(i, _)| i).collect(), hidden.len())
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        egui::Panel::top("param_tools").show(ui, |ui| {
            ui.add_space(3.0);
            self.toolbar(ui, shared);
            ui.add_space(3.0);
        });
        // Below the table where there is no room beside it.
        if ui.available_width() < 760.0 {
            egui::Panel::bottom("param_detail_below")
                .resizable(true)
                .default_size(ui.available_height() * 0.3)
                .size_range(60.0..=(ui.available_height() * 0.5).max(60.0))
                .show(ui, |ui| self.detail(ui));
        } else {
            egui::Panel::right("param_detail")
                .default_size(320.0)
                .size_range(240.0..=520.0)
                .show(ui, |ui| self.detail(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| self.table(ui));
        if self.ask_unlock {
            self.unlock_dialog(&ui.ctx().clone());
        }
        if self.confirm {
            self.confirm_dialog(&ui.ctx().clone(), shared);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, shared: &mut Shared) {
        let up = shared.link == Link::Up;
        let busy = self.progress.is_some() || self.writing;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(up && !busy, egui::Button::new("Read all")).clicked() {
                shared.info("Reading …");
                self.read_all(shared);
            }
            let bad = self.edits.iter().any(|(i, t)| self.params()[*i].parse_checked(t).is_err());
            let text = format!("Write {}…", count(self.edits.len(), "change"));
            let no_backup = match &self.backup {
                Backup::Missing(why) => Some(format!("Writing needs a backup: {why}")),
                _ => None,
            };
            let ready = up && !busy && !self.edits.is_empty() && !bad && self.source == Source::Drive && no_backup.is_none();
            if ui
                .add_enabled(ready, theme::primary(&text))
                .on_disabled_hover_text(match &no_backup {
                    Some(why) if up => why,
                    _ if bad => "Correct the red values first",
                    _ => "Connect and change a value first",
                })
                .clicked()
            {
                self.confirm = true;
                self.risk_accepted = false;
            }
            if ui.add_enabled(!self.edits.is_empty() && !busy, egui::Button::new("Discard changes")).clicked() {
                self.edits.clear();
            }
            ui.separator();
            if ui.add_enabled(shared.link == Link::Down && self.edits.is_empty(), egui::Button::new("Open…")).clicked() {
                shared.dialog(shared.folders.params.clone(), |d| d.add_filter("JMC parameters", &["xml"]).pick_file(), Picked::OpenParams);
            }
            let saveable = !busy && (self.opened.is_some() || (self.source == Source::Drive && self.incomplete().is_none()));
            if ui
                .add_enabled(saveable, egui::Button::new("Save as…"))
                .on_hover_text("Saves in JMC's format. For a connected drive: the values it holds now, without unwritten changes.")
                .clicked()
            {
                shared.dialog(
                    shared.folders.params.clone(),
                    |d| d.add_filter("JMC parameters", &["xml"]).set_file_name("parameters.xml").save_file(),
                    Picked::SaveParams,
                );
            }
            if ui.add_enabled(self.source != Source::Empty, egui::Button::new("Compare…")).clicked() {
                shared.dialog(shared.folders.params.clone(), |d| d.add_filter("JMC parameters", &["xml"]).pick_file(), Picked::CompareParams);
            }
            if self.comparison.is_some() {
                if ui.add_enabled(!busy, egui::Button::new("Stage file values")).on_hover_text("Puts the different file values into the New column").clicked() {
                    self.stage_comparison(shared);
                }
                if ui.button("End comparison").clicked() {
                    self.end_comparison();
                }
            }
            self.restore_menu(ui, up && !busy, shared);
            ui.separator();
            let mut unlocked = self.unlocked;
            if ui.add_enabled(!self.writing, egui::Checkbox::new(&mut unlocked, "Unlock motor and factory data")).changed() {
                if unlocked {
                    self.ask_unlock = true;
                } else {
                    self.lock_again();
                }
            }
            if let Some((done, total)) = self.progress {
                ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(120.0).text(format!("{done}/{total}")));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .hint_text("Search code or name")
                    .desired_width(200.0),
            );
            let mut groups: Vec<String> = self.params().iter().map(|p| p.group.clone()).collect();
            groups.dedup();
            egui::ComboBox::from_id_salt("group")
                .width(210.0)
                .selected_text(self.group.clone().unwrap_or_else(|| "All groups".into()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.group, None, "All groups");
                    for g in groups {
                        ui.selectable_value(&mut self.group, Some(g.clone()), g);
                    }
                });
            ui.selectable_value(&mut self.show, Show::All, "All");
            ui.selectable_value(&mut self.show, Show::Changed, "Changed");
            ui.selectable_value(&mut self.show, Show::NotDefault, "Not default");
            if self.comparison.is_some() {
                ui.selectable_value(&mut self.show, Show::Different, "Different");
            }
            ui.separator();
            ui.label("Hide:");
            ui.checkbox(&mut self.hide_read_only, "Read-only");
            ui.checkbox(&mut self.hide_factory, "Motor and factory data");
            ui.checkbox(&mut self.hide_reserved, "Unused")
                .on_hover_text("Entries in JMC's list that this drive does not have");
            let hidden = self.visible().1;
            if hidden > 0 {
                ui.weak(format!("({hidden} hidden)"));
            }
        });
    }

    fn restore_menu(&mut self, ui: &mut egui::Ui, ready: bool, shared: &mut Shared) {
        let Some(folder) = self.backup_folder.clone() else {
            return;
        };
        let mut chosen = None;
        ui.add_enabled_ui(ready && self.edits.is_empty(), |ui| {
            ui.menu_button("Restore backup", |ui| {
                let files = backup::list(&folder);
                if files.is_empty() {
                    ui.weak("No backups yet");
                }
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for path in files {
                            let name = path.file_stem().unwrap_or_default().to_string_lossy();
                            if ui.button(name).clicked() {
                                chosen = Some(path);
                            }
                        }
                    });
            })
            .response
            .on_hover_text("Values this tool saved before anything was changed")
            .on_disabled_hover_text("Connect and discard changes first");
        });
        if let Some(path) = chosen {
            self.restore(&path, shared);
        }
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        let (rows, _) = self.visible();
        let value_title = match &self.source {
            Source::Empty => "Value".to_owned(),
            Source::Drive => "Drive".to_owned(),
            Source::File(name) => name.clone(),
        };
        let other_title = self.comparison.as_ref().map(|c| c.name.clone());
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .sense(egui::Sense::click())
            .column(Column::exact(64.0))
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(
                Column::initial(90.0)
                    .at_least(60.0)
                    .clip(true)
                    .resizable(true),
            )
            .column(Column::exact(100.0));
        if other_title.is_some() {
            table = table.column(
                Column::initial(100.0)
                    .at_least(60.0)
                    .clip(true)
                    .resizable(true),
            );
        }
        table
            .column(
                Column::initial(100.0)
                    .at_least(40.0)
                    .clip(true)
                    .resizable(true),
            )
            .header(24.0, |mut h| {
                let mut titles = vec!["Code", "Name", &value_title, "New"];
                titles.extend(other_title.as_deref());
                titles.push("Unit");
                for t in titles {
                    h.col(|ui| {
                        ui.strong(t).on_hover_text(t);
                    });
                }
            })
            .body(|body| {
                body.rows(26.0, rows.len(), |mut row| {
                    let i = rows[row.index()];
                    self.row(i, &mut row);
                });
            });
    }

    fn row(&mut self, i: usize, row: &mut egui_extras::TableRow<'_, '_>) {
        let Some(p) = self.file.as_ref().map(|f| &f.params[i]) else {
            return;
        };
        let locked = self.locked(p);
        let value = self.values[i];
        row.set_selected(self.selected == Some(i));
        row.col(|ui| {
            ui.monospace(&p.code);
        });
        row.col(|ui| {
            ui.add(
                egui::Label::new(p.name.replace('\n', " "))
                    .selectable(false)
                    .truncate(),
            );
        });
        row.col(|ui| {
            let text = match value {
                Some(v) => p.format(v),
                None if self.refused.contains(&p.address) => "n/a".into(),
                None => "–".into(),
            };
            let text = RichText::new(text).monospace();
            if value.is_some_and(|v| !p.within_limits(v)) {
                ui.label(text.color(theme::bad()))
                    .on_hover_text("Outside JMC's limits");
            } else {
                ui.label(text);
            }
        });
        row.col(|ui| {
            if p.unused {
                ui.weak("unused");
                return;
            }
            if p.read_only {
                ui.weak("read only");
                return;
            }
            if locked {
                ui.weak("locked");
                return;
            }
            let mut text = self.edits.get(&i).cloned().unwrap_or_default();
            let error = if text.is_empty() {
                None
            } else {
                p.parse_checked(&text).err()
            };
            let color = match (&error, text.is_empty()) {
                (Some(_), _) => Some(theme::bad()),
                (None, false) => Some(theme::warn()),
                (None, true) => None,
            };
            let mut edit = TextEdit::singleline(&mut text)
                .id(egui::Id::unique(("edit", p.address)))
                .font(egui::TextStyle::Monospace)
                .desired_width(84.0);
            if let Some(color) = color {
                edit = edit.text_color(color);
            }
            let mut response = ui.add_enabled(value.is_some() && !self.writing, edit);
            if response.gained_focus() {
                self.selected = Some(i);
            }
            if let Some(e) = &error {
                response = response.on_hover_text(e);
            }
            if response.changed() {
                let same = p.parse_checked(&text).is_ok_and(|v| Some(v) == value);
                if text.trim().is_empty() || (same && !response.has_focus()) {
                    self.edits.remove(&i);
                } else {
                    self.edits.insert(i, text);
                }
            } else if response.lost_focus()
                && p.parse_checked(&text).is_ok_and(|v| Some(v) == value)
            {
                self.edits.remove(&i);
            }
        });
        if let Some(c) = &self.comparison {
            let text = c.values[i].map_or("–".into(), |v| p.format(v));
            let text = RichText::new(text).monospace();
            let text = if self.differs(i) {
                text.color(theme::warn())
            } else {
                text
            };
            row.col(|ui| {
                ui.label(text);
            });
        }
        row.col(|ui| {
            ui.weak(&p.unit);
        });
        if row.response().clicked() {
            self.selected = Some(i);
        }
    }

    fn detail(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let Some((i, p)) = self
            .selected
            .and_then(|i| Some((i, self.params().get(i)?.clone())))
        else {
            ui.weak("Select a parameter to see its description.");
            return;
        };
        let editable = !self.locked(&p) && self.values[i].is_some() && !self.writing;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.heading(&p.code);
                ui.label(RichText::new(&p.name).strong());
                ui.add_space(4.0);
                egui::Grid::new("facts").num_columns(2).show(ui, |ui| {
                    let facts = [
                        ("Now", self.values[i].map_or("–".into(), |v| p.format(v))),
                        ("Default", p.default.clone()),
                        ("Range", p.range_text.clone()),
                        ("Active", p.effective.trim().to_owned()),
                        ("Register", format!("0x{:04X}", p.address)),
                    ];
                    for (k, v) in facts {
                        ui.weak(k);
                        ui.add(egui::Label::new(v).wrap());
                        ui.end_row();
                    }
                });
                if self.values[i].is_some_and(|v| !p.within_limits(v)) {
                    ui.colored_label(theme::bad(), "The present value is outside JMC's limits.");
                }
                if p.unused {
                    ui.weak("This drive does not have this parameter.");
                }
                if p.authority > 0 {
                    ui.colored_label(
                        theme::bad(),
                        "Motor or factory data. Wrong values can damage motor or drive.",
                    );
                }
                if p.shutdown_setting {
                    ui.colored_label(theme::warn(), "Change only while the motor is disabled.");
                }
                if !p.options.is_empty() {
                    ui.add_space(6.0);
                    let now = self
                        .edits
                        .get(&i)
                        .and_then(|t| p.parse_checked(t).ok())
                        .or(self.values[i]);
                    for (value, label) in &p.options {
                        if ui
                            .add_enabled(
                                editable,
                                egui::RadioButton::new(now == Some(*value), label),
                            )
                            .clicked()
                        {
                            self.stage(i, *value);
                        }
                    }
                }
                if let Ok(d) = p.parse_checked(&p.default)
                    && ui
                        .add_enabled(
                            editable && self.values[i] != Some(d),
                            egui::Button::new("Stage default"),
                        )
                        .clicked()
                {
                    self.stage(i, d);
                }
                if !p.description.is_empty() {
                    ui.separator();
                    ui.label(&p.description);
                }
            });
    }

    fn stage(&mut self, i: usize, value: i32) {
        if self.values[i] == Some(value) {
            self.edits.remove(&i);
        } else {
            let text = self.params()[i].format(value);
            self.edits.insert(i, text);
        }
    }

    /// Locks protected parameters and drops changes made to them.
    fn lock_again(&mut self) {
        self.unlocked = false;
        let params = self.file.as_ref().map_or(&[][..], |f| &f.params);
        self.edits.retain(|i, _| params[*i].authority == 0);
    }

    fn unlock_dialog(&mut self, ctx: &egui::Context) {
        let mut unlock = false;
        let mut close = false;
        let response = egui::Modal::new(egui::Id::unique("unlock")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Unlock motor and factory data?");
            ui.add_space(4.0);
            ui.colored_label(theme::bad(), "Wrong values can make the motor run away, overheat, or damage the drive.");
            ui.label(
                "These values describe the motor and the drive electronics. JMC sets them at the factory. \
                 Save the present parameters to a file before you change any of them.",
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                close = ui.add(theme::primary("Keep locked")).clicked();
                unlock = ui.button("Unlock").clicked();
            });
        });
        if unlock {
            self.unlocked = true;
            // Otherwise unlocking would seem to do nothing.
            self.hide_factory = false;
        }
        if unlock || close || response.should_close() {
            self.ask_unlock = false;
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context, shared: &mut Shared) {
        let changes: Vec<(usize, i32)> = self
            .edits
            .iter()
            .filter_map(|(i, t)| Some((*i, self.params()[*i].parse_checked(t).ok()?)))
            .collect();
        let mut write = false;
        let mut close = false;
        let response = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(format!(
                "Write {} to the drive?",
                count(changes.len(), "value")
            ));
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    egui::Grid::new("changes")
                        .num_columns(4)
                        .striped(true)
                        .show(ui, |ui| {
                            for (i, new) in &changes {
                                let p = &self.params()[*i];
                                ui.monospace(&p.code);
                                ui.add_sized(
                                    [250.0, 18.0],
                                    egui::Label::new(p.name.replace('\n', " ")).truncate(),
                                );
                                ui.monospace(self.values[*i].map_or("?".into(), |v| p.format(v)));
                                ui.label(
                                    RichText::new(format!("→ {}", p.format(*new)))
                                        .monospace()
                                        .color(theme::warn()),
                                );
                                ui.end_row();
                            }
                        });
                });
            ui.add_space(6.0);
            let any = |f: fn(&Param) -> bool| changes.iter().any(|(i, _)| f(&self.params()[*i]));
            ui.label("Stop the machine first. New values can act at once and move the motor.");
            if let Backup::Saved(path) = &self.backup {
                ui.weak(format!("Backup: {}", file_name(path)));
            }
            if any(|p| p.shutdown_setting) {
                ui.colored_label(
                    theme::warn(),
                    "Some values may only be changed while the motor is disabled.",
                );
            }
            if any(needs_restart) {
                ui.colored_label(
                    theme::warn(),
                    "Some values need the drive switched off and on.",
                );
            }
            if any(affects_link) {
                ui.colored_label(
                    theme::warn(),
                    "Baud rate or slave address changes. You may have to connect again.",
                );
            }
            let codes = |f: fn(&Param) -> bool| -> String {
                let list: Vec<_> = changes
                    .iter()
                    .map(|(i, _)| &self.params()[*i])
                    .filter(|p| f(p))
                    .map(|p| p.code.as_str())
                    .collect();
                list.join(", ")
            };
            let factory = codes(|p| p.authority > 0);
            if !factory.is_empty() {
                ui.colored_label(
                    theme::bad(),
                    format!(
                        "Motor or factory data: {factory}. Wrong values can damage motor or drive."
                    ),
                );
            }
            let risky = !factory.is_empty();
            let mut accepted = self.risk_accepted;
            if risky {
                ui.checkbox(
                    &mut accepted,
                    "I have a backup and want to change these values",
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                write = ui
                    .add_enabled(!risky || accepted, theme::primary("Write to drive"))
                    .clicked();
                close = ui.button("Cancel").clicked();
            });
            accepted
        });
        self.risk_accepted = response.inner;
        if write {
            let words: Result<Vec<_>, String> = changes
                .iter()
                .map(|(i, v)| {
                    let p = &self.params()[*i];
                    Ok((p.address, p.encode(*v)?))
                })
                .collect();
            match words {
                Ok(words) => {
                    self.writing = true;
                    self.written.clear();
                    shared.info("Writing …");
                    shared.send(Command::Write(words));
                }
                Err(e) => shared.error(e),
            }
        }
        if write || close || response.should_close() {
            self.confirm = false;
        }
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("Cannot save {}: {e}", path.display()))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
impl ParamsTab {
    fn index(&self, code: &str) -> usize {
        self.params().iter().position(|p| p.code == code).unwrap()
    }

    pub fn test_is_unused(&self, code: &str) -> bool {
        self.params()[self.index(code)].unused
    }

    pub fn test_discard(&mut self) {
        self.edits.clear();
    }

    pub fn test_edit(&mut self, code: &str, text: &str) {
        let i = self.index(code);
        self.edits.insert(i, text.into());
        self.selected = Some(i);
    }

    pub fn test_unlocked(&self) -> bool {
        self.unlocked
    }

    pub fn test_find(&mut self, text: &str) {
        self.filter = text.into();
        self.selected = Some(self.index("P06-23"));
    }

    pub fn test_address(&self, code: &str) -> u16 {
        self.params()[self.index(code)].address
    }

    pub fn test_related(&self, code: &str) -> Vec<&str> {
        let related = self.related(&[self.index(code)]);
        related
            .iter()
            .map(|&i| self.params()[i].code.as_str())
            .collect()
    }

    pub fn test_value(&self, code: &str) -> Option<String> {
        let i = self.index(code);
        self.values[i].map(|v| self.params()[i].format(v))
    }
}
