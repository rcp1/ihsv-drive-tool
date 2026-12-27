// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Drives the real window against the simulated drive, without a display.
//! Pictures go to `target/shots`.

use super::*;
use crate::scope::{Mode, State};
use egui_kittest::{Harness, kittest::Queryable};
use std::time::{Duration, Instant};

pub type H = Harness<'static, App>;

pub fn open() -> Option<H> {
    download::available().or_else(|| {
        eprintln!("JMC files not found, skipped. Set JMC_FILES to their folder");
        None
    })?;
    Some(
        Harness::builder()
            .with_accessibility_check(false)
            .with_size([1280.0, 800.0])
            .with_step_dt(1.0 / 60.0)
            .build_eframe(|cc| {
                // The real window gets this from eframe.
                cc.egui_ctx.add_font_provider(std::sync::Arc::new(
                    egui_system_font_provider::SystemFontProvider::new(),
                ));
                App::new(cc)
            }),
    )
}

fn wait(h: &mut H, what: &str, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !done(h.state()) {
        assert!(
            Instant::now() < end,
            "timed out: {what}; status: {}",
            h.state().shared.status
        );
        std::thread::sleep(Duration::from_millis(15));
        h.step();
    }
    h.run_steps(3);
}

fn shot(h: &mut H, name: &str) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/shots");
    std::fs::create_dir_all(&dir).unwrap();
    h.render().expect("render").save(dir.join(name)).unwrap();
}

fn click(h: &mut H, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

/// Turns the mouse wheel where the mouse is; positive zooms in.
fn wheel(h: &mut H, delta: f32) {
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, delta),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(30);
}

fn connect(h: &mut H) {
    h.state_mut().settings.port = SIMULATED.into();
    h.run_steps(2);
    click(h, "Connect");
    wait(h, "read all", |a| {
        a.shared.status.contains("parameters read")
    });
}

/// Starts the program with saved settings, as after a restart.
fn restart(settings: Settings) -> H {
    struct Saved(String);
    impl eframe::Storage for Saved {
        fn get_string(&self, key: &str) -> Option<String> {
            (key == eframe::APP_KEY).then(|| self.0.clone())
        }
        fn set_string(&mut self, _: &str, value: String) {
            self.0 = value;
        }
        fn remove_string(&mut self, _: &str) {}
        fn flush(&mut self) {}
    }
    // The window wants it for its whole life.
    let saved = Box::leak(Box::new(Saved(String::new())));
    eframe::set_value(saved, eframe::APP_KEY, &settings);
    Harness::builder()
        .with_accessibility_check(false)
        .with_size([1280.0, 800.0])
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| {
            cc.egui_ctx.add_font_provider(std::sync::Arc::new(
                egui_system_font_provider::SystemFontProvider::new(),
            ));
            cc.storage = Some(saved);
            App::new(cc)
        })
}

#[test]
fn file_dialogs_remember_their_folder() {
    let Some(mut h) = open() else { return };
    let dir = std::env::temp_dir().join(format!("jmc-folders-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pick = |h: &mut H, picked| {
        h.state().shared.dialogs.send(picked).unwrap();
        h.run_steps(3);
    };
    pick(&mut h, Picked::SaveCsv(dir.join("plot.csv")));
    let folders = h.state().settings.folders.clone();
    assert_eq!((folders.params, folders.csv), (None, Some(dir.clone())));
    pick(&mut h, Picked::CompareParams(dir.join("missing.xml")));
    let h = restart(h.state().settings.clone());
    let folders = &h.state().shared.folders;
    assert_eq!(folders.params.as_ref(), Some(&dir));
    assert_eq!(folders.csv.as_ref(), Some(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn asks_for_missing_jmc_files() {
    let Some(mut h) = open() else { return };
    let dir = h.state().settings.vendor_dir.clone().unwrap();
    let types = std::mem::take(&mut h.state_mut().types);
    assert!(!types.is_empty());
    h.run_steps(3);
    assert!(h.query_by_label("Download from rocketronics.de").is_some());
    assert!(h.query_by_label("Choose folder…").is_some());
    shot(&mut h, "18_no_files.png");
    let send = |h: &mut H, what| {
        h.state().shared.dialogs.send(what).unwrap();
        h.run_steps(3);
    };
    h.state_mut().downloading = true;
    send(&mut h, Picked::Downloading("Downloading 1 MB".into()));
    assert_eq!(h.state().shared.status, "Downloading 1 MB");
    // A failure allows another try, success loads the files.
    send(&mut h, Picked::Downloaded(Err("no network".into())));
    assert!(h.state().shared.is_error && !h.state().downloading);
    assert!(h.query_by_label("Download from rocketronics.de").is_some());
    h.state_mut().downloading = true;
    send(&mut h, Picked::Downloaded(Ok(dir)));
    assert!(!h.state().downloading);
    assert_eq!(h.state().types.len(), types.len());
    assert!(h.query_by_label("Download from rocketronics.de").is_none());
    click(&mut h, "Options");
    assert!(h.query_by_label("Download from rocketronics.de").is_some());
    shot(&mut h, "19_files_options.png");
}

#[test]
fn jmc_folder_is_fixed_while_connected() {
    let Some(mut h) = open() else { return };
    assert!(h.state().can_change_type());
    connect(&mut h);
    assert!(!h.state().can_change_type());
    // A dialog can still be open from before connecting.
    let value = h.state().params.test_value("P02-03");
    assert!(value.is_some());
    let dir = h.state().settings.vendor_dir.clone().unwrap();
    h.state()
        .shared
        .dialogs
        .send(Picked::VendorDir(dir))
        .unwrap();
    h.run_steps(3);
    assert!(h.state().shared.is_error);
    assert_eq!(h.state().params.test_value("P02-03"), value);
}

#[test]
fn connects_on_start_if_wanted() {
    let Some(mut h) = open() else { return };
    // Off until chosen.
    assert!(!h.state().settings.connect_on_start);
    h.state_mut().settings.port = SIMULATED.into();
    h.run_steps(5);
    assert!(h.state().shared.link == Link::Down);
    let off = restart(h.state().settings.clone());
    assert!(off.state().shared.link == Link::Down);

    // Ticking it does not connect right away, only the next start does.
    click(&mut h, "Options");
    click(&mut h, "Connect on start");
    assert!(h.state().shared.link == Link::Down);
    let mut h = restart(h.state().settings.clone());
    wait(&mut h, "connects by itself", |a| {
        a.shared.status.contains("parameters read")
    });
    // Can be switched off without disconnecting, unlike the connection itself.
    click(&mut h, "Options");
    shot(&mut h, "17_connect_on_start.png");
    click(&mut h, "Find automatically");
    assert!(h.state().settings.search);
    click(&mut h, "Connect on start");
    assert!(!h.state().settings.connect_on_start);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Connect on start").is_none());
    // Disconnecting stays disconnected.
    click(&mut h, "Disconnect");
    wait(&mut h, "disconnect", |a| a.shared.link == Link::Down);
    h.run_steps(200);
    assert!(h.state().shared.link == Link::Down);
}

#[test]
fn edit_write_and_compare() {
    let Some(mut h) = open() else { return };
    shot(&mut h, "1_offline.png");
    click(&mut h, "Options");
    assert!(h.query_by_label("Find automatically").is_some());
    shot(&mut h, "1b_options.png");
    for (name, wanted) in [("Light", egui::Theme::Light), ("Dark", egui::Theme::Dark)] {
        click(&mut h, name);
        assert_eq!(h.ctx.theme(), wanted);
    }
    click(&mut h, "System");
    // Each drive type can be chosen, and the options stay open for more.
    let original = h.state().settings.drive.clone();
    let other = h.state().types.iter().map(|t| t.label.clone());
    let other = other.into_iter().find(|l| *l != original).expect("types");
    for label in [other, original] {
        h.get_all_by_role(egui::accesskit::Role::ComboBox)
            .find(|n| n.value().as_deref() == Some(&*friendly(&h.state().settings.drive)))
            .expect("drive type list")
            .click();
        h.run_steps(4);
        click(&mut h, &friendly(&label));
        assert_eq!(h.state().settings.drive, label);
        assert!(h.query_by_label("Find automatically").is_some());
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    connect(&mut h);
    assert!(h.query_by_label("firmware 604").is_some());
    assert!(h.state().wrong_type().is_none());
    h.state_mut().firmware = Some(512);
    assert!(h.state().wrong_type().is_some());
    h.state_mut().firmware = Some(604);
    assert_eq!(h.state().shared.status, "124 parameters read");
    // Hidden at first: P00-05 motor data, P00-06 read-only, P00-27 unused.
    let shown =
        |h: &H| ["P00-05", "P00-06", "P00-21", "P00-27"].map(|c| h.query_by_label(c).is_some());
    assert_eq!(shown(&h), [false, false, true, false]);
    shot(&mut h, "2_read.png");
    for box_ in ["Read-only", "Motor and factory data", "Unused"] {
        click(&mut h, box_);
    }
    // With everything shown, the last two are further down than the window reaches.
    assert_eq!(shown(&h)[..2], [true, true]);
    assert!(h.query_by_label_contains("hidden)").is_none());
    for box_ in ["Read-only", "Motor and factory data", "Unused"] {
        click(&mut h, box_);
    }
    assert_eq!(shown(&h), [false, false, true, false]);
    click(&mut h, "Unused");
    assert_eq!(shown(&h), [false, false, true, true]);
    // It would return its own number, so it is not read.
    assert_eq!(h.state().params.test_value("P00-27"), None);
    click(&mut h, "Unused");

    // An impossible value blocks writing.
    h.state_mut().params.test_edit("P02-03", "250");
    h.run_steps(2);
    shot(&mut h, "3_bad_value.png");
    h.get_by_label("Write 1 change…").click();
    h.run_steps(3);
    assert!(h.query_by_label("Write to drive").is_none());

    h.state_mut().params.test_edit("P02-03", "99.9");
    h.state_mut().params.test_edit("P03-09", "8000");
    h.run_steps(2);
    click(&mut h, "Write 2 changes…");
    shot(&mut h, "4_confirm.png");
    assert_eq!(
        h.state().params.test_value("P02-03").as_deref(),
        Some("30.0"),
        "written without confirmation"
    );
    click(&mut h, "Write to drive");
    wait(&mut h, "write", |a| {
        !a.params.has_edits() && a.shared.status.contains("written and checked")
    });
    assert_eq!(
        h.state().params.test_value("P02-03").as_deref(),
        Some("99.9")
    );
    assert!(
        h.state()
            .shared
            .status
            .contains("Switch the drive off and on to use P03-09"),
        "{}",
        h.state().shared.status
    );

    // Save, compare with JMC's example file, stage.
    let saved = std::env::temp_dir().join(format!("ihsv-drive-tool-{}.xml", std::process::id()));
    let example = h
        .state()
        .types
        .iter()
        .find(|t| t.label == "513 V6")
        .unwrap()
        .params
        .clone();
    let App { params, shared, .. } = h.state_mut();
    params.save(&saved, shared);
    assert!(!shared.is_error, "{}", shared.status);
    params.compare_with(&example, shared);
    assert!(
        shared.status.starts_with("2 differences"),
        "{}",
        shared.status
    );
    h.run_steps(3);
    click(&mut h, "Stage file values");
    shot(&mut h, "5_compare.png");
    assert!(h.state().params.has_edits());
    click(&mut h, "Discard changes");
    click(&mut h, "Disconnect");
    wait(&mut h, "disconnect", |a| a.shared.link == Link::Down);

    // Saved file opens again and holds the written values.
    let App { params, shared, .. } = h.state_mut();
    params.open(&saved, shared);
    assert!(!shared.is_error, "{}", shared.status);
    assert_eq!(params.test_value("P03-09").as_deref(), Some("8000"));
    std::fs::remove_file(saved).unwrap();
}

#[test]
fn writing_reads_only_what_may_have_changed() {
    let Some(mut h) = open() else { return };
    // Gains that follow the rigidity level, as JMC describes it.
    let related = |h: &H, code: &str| h.state().params.test_related(code).join(" ");
    let gains = "P02-00 P02-01 P02-03 P02-04 P02-10 P02-11 P02-13 P02-14 P08-20";
    assert_eq!(related(&h, "P01-03"), format!("P01-02 P01-04 {gains}"));
    assert_eq!(related(&h, "P01-30"), "");

    let address = |h: &H, code: &str| h.state().params.test_address(code);
    let (level, gain) = (address(&h, "P01-03"), address(&h, "P02-00"));
    let mut sim = SimDrive::new(h.state().params.simulated_registers());
    sim.linked = Some((level, gain));
    h.state().shared.send(Command::Attach(Box::new(sim), 1));
    wait(&mut h, "read all", |a| {
        a.shared.status.contains("parameters read")
    });
    for (code, value, status) in [
        (
            "P01-03",
            "15",
            "P01-03 written and checked. The drive also changed P02-00",
        ),
        ("P01-30", "60", "P01-30 written and checked"),
    ] {
        h.state_mut().params.test_edit(code, value);
        h.run_steps(3);
        click(&mut h, "Write 1 change…");
        click(&mut h, "Write to drive");
        wait(&mut h, "written", |a| a.shared.status.contains("checked"));
        assert_eq!(h.state().shared.status, status);
        assert_eq!(
            h.state().params.test_value(code).as_deref(),
            Some(value),
            "{code}"
        );
    }
    assert_eq!(
        h.state().params.test_value("P02-00").as_deref(),
        Some("1.5")
    );
}

#[test]
fn parameters_change_while_plotting() {
    let Some(mut h) = open() else { return };
    connect(&mut h);
    click(&mut h, "Options");
    click(&mut h, "Side by side");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    click(&mut h, "Position, speed, torque");
    click(&mut h, "Start");
    wait(&mut h, "plotting", |a| a.scope.test_picture().len() > 20);
    // Both are on screen; the plot keeps its samples and runs on.
    h.state_mut().params.test_edit("P02-03", "45.0");
    h.run_steps(3);
    shot(&mut h, "21_side_by_side.png");
    click(&mut h, "Write 1 change…");
    click(&mut h, "Write to drive");
    wait(&mut h, "written", |a| {
        !a.params.has_edits() && a.shared.status.contains("written and checked")
    });
    assert_eq!(
        h.state().params.test_value("P02-03").as_deref(),
        Some("45.0")
    );
    let last = |h: &H| h.state().scope.test_left_end();
    let (_, oldest) = last(&h);
    wait(&mut h, "still plotting", |a| {
        a.scope.test_left_end().1 < oldest - 0.5
    });
    click(&mut h, "Stop");
    // A view in its own window, also after a restart.
    let path = h
        .state()
        .settings
        .layout
        .find_tab(&Tab::Parameters)
        .unwrap();
    let place = egui::Rect::from_min_size(egui::pos2(560.0, 180.0), egui::vec2(640.0, 520.0));
    h.state_mut().settings.layout.detach_tab(path, place);
    h.run_steps(5);
    shot(&mut h, "22_window.png");
    assert!(h.query_by_label("Read all").is_some());
    assert!(h.query_by_label("Live values").is_some());
    let mut again = restart(h.state().settings.clone());
    again.run_steps(5);
    assert!(again.query_by_label("Read all").is_some());
    assert!(again.query_by_label("Live values").is_some());
    click(&mut again, "Options");
    click(&mut again, "One at a time");
    assert!(again.query_by_label("Live values").is_none());
}

#[test]
fn reference_shows_what_changed() {
    let Some(mut h) = open() else { return };
    connect(&mut h);
    click(&mut h, "Plot");
    let references = |h: &H| h.state().scope.test_references();
    let capture = |h: &mut H| {
        click(h, "Start");
        wait(h, "capture", |a| a.shared.status == "Fast capture complete");
    };
    click(&mut h, "Fast capture");
    // The command: ripple on the feedback also rises while braking.
    h.state_mut().scope.test_fast(1, 500.0);
    // Nothing to keep yet.
    click(&mut h, "Keep as reference");
    assert_eq!(references(&h), 0);
    capture(&mut h);
    click(&mut h, "Keep as reference");
    assert_eq!(references(&h), 4);
    assert!(h.query_by_label("Same parameters").is_some());

    // Changed after the picture was made, so not part of it yet.
    click(&mut h, "Parameters");
    h.state_mut().params.test_edit("P02-03", "45.0");
    h.run_steps(3);
    click(&mut h, "Write 1 change…");
    click(&mut h, "Write to drive");
    wait(&mut h, "write", |a| {
        !a.params.has_edits() && a.shared.status.contains("written and checked")
    });
    click(&mut h, "Plot");
    assert!(h.query_by_label("Same parameters").is_some());
    capture(&mut h);
    h.event(egui::Event::PointerMoved(egui::pos2(900.0, 200.0)));
    h.run_steps(4);
    shot(&mut h, "20_reference.png");
    let change = "P02-03 Speed feedforward gain: 30.0 → 45.0";
    assert!(h.query_by_label(change).is_some());
    assert!(h.query_by_label("Speed error [rpm]").is_some());

    // Other signals have no reference; another trigger gives a warning.
    let warned = |h: &H| h.query_by_label_contains("Made in another way").is_some();
    assert!(!warned(&h));
    h.state_mut().scope.test_fast(1, 600.0);
    capture(&mut h);
    assert!(warned(&h));
    click(&mut h, "Torque loop");
    // Its second signal is the speed.
    h.state_mut().scope.test_fast(1, 500.0);
    capture(&mut h);
    assert!((1..4).contains(&references(&h)), "{}", references(&h));

    // Live pictures are not mixed with fast ones.
    click(&mut h, "Live values");
    assert_eq!(references(&h), 0);
    click(&mut h, "Trigger once");
    h.state_mut().scope.test_window(1.0);
    click(&mut h, "Start");
    let done = |a: &App| a.scope.test_state() == (Mode::Single, State::Done);
    wait(&mut h, "live capture", done);
    click(&mut h, "Keep as reference");
    assert_eq!(references(&h), 7);
    click(&mut h, "Remove");
    assert_eq!(references(&h), 0);
}

#[test]
fn scope_rolls_and_triggers() {
    let Some(mut h) = open() else { return };
    connect(&mut h);
    click(&mut h, "Plot");
    // Every value of the drive is listed without measuring.
    wait(&mut h, "all values", |a| a.scope.test_listed() == (29, 29));
    assert!(h.query_by_label("d00").is_some());
    shot(&mut h, "5b_values.png");
    let ticked = |h: &H| h.state().scope.test_ticked();
    click(&mut h, "All");
    assert_eq!(ticked(&h), 29);
    click(&mut h, "Start");
    wait(&mut h, "all plotted", |a| a.scope.test_picture().len() > 20);
    assert_eq!(h.state().scope.test_picture()[0].values.len(), 29);
    shot(&mut h, "5c_all.png");
    // Without any signal the measurement ends.
    click(&mut h, "None");
    assert_eq!(ticked(&h), 0);
    assert!(h.query_by_label("Start").is_some());
    click(&mut h, "Position, speed, torque");
    assert_eq!(ticked(&h), 7);
    click(&mut h, "Start");
    let t = Instant::now();
    wait(&mut h, "rolling", |_| t.elapsed() > Duration::from_secs(4));
    shot(&mut h, "6_roll.png");
    // The shown time changes without losing what was measured.
    let span = |h: &H| -h.state().scope.test_picture()[0].t;
    click(&mut h, "1 s");
    assert!((0.8..=1.0).contains(&span(&h)), "{}", span(&h));
    shot(&mut h, "6b_roll_1s.png");
    // Zooming out brings back older data.
    h.event(egui::Event::PointerMoved(egui::pos2(900.0, 300.0)));
    h.run_steps(4);
    wheel(&mut h, -400.0);
    assert!(span(&h) > 3.0, "{}", span(&h));
    // But never beyond the oldest sample.
    wheel(&mut h, -3000.0);
    let (left, oldest) = h.state().scope.test_left_end();
    assert!(left >= oldest && left < oldest + 1.0, "{left} {oldest}");
    click(&mut h, "20 s");
    assert!(span(&h) > 3.5, "{}", span(&h));
    // The mouse reads the time it points to.
    h.event(egui::Event::PointerMoved(egui::pos2(900.0, 300.0)));
    h.run_steps(4);
    let t = h.state().scope.test_pointer().expect("mouse over a plot");
    assert!((-20.0..0.0).contains(&t), "{t}");
    shot(&mut h, "6c_roll_mouse.png");
    click(&mut h, "Trigger once");
    h.state_mut().scope.test_window(2.0);
    wait(&mut h, "capture", |a| {
        a.scope.test_state() == (Mode::Single, State::Done)
    });
    h.run_steps(5);
    h.event(egui::Event::PointerMoved(egui::pos2(900.0, 400.0)));
    h.run_steps(4);
    shot(&mut h, "7_single.png");
    // The wheel zooms around the mouse, a double click undoes it.
    let time_at = |h: &mut H, x: f32| {
        h.event(egui::Event::PointerMoved(egui::pos2(x, 400.0)));
        h.run_steps(4);
        h.state().scope.test_pointer().expect("mouse over a plot")
    };
    let full = time_at(&mut h, 1200.0) - time_at(&mut h, 900.0);
    let centre = time_at(&mut h, 900.0);
    wheel(&mut h, 200.0);
    assert!((time_at(&mut h, 900.0) - centre).abs() < 0.01);
    let zoomed = time_at(&mut h, 1200.0) - time_at(&mut h, 900.0);
    assert!(zoomed < full * 0.6, "{full} {zoomed}");
    shot(&mut h, "7b_zoomed.png");
    // Out again, but not beyond the captured time.
    wheel(&mut h, -2000.0);
    let out = time_at(&mut h, 1200.0) - time_at(&mut h, 900.0);
    assert!((out - full).abs() < 0.03, "{full} {out}");
    wheel(&mut h, 200.0);
    // A rectangle zooms time in all plots and height in its own.
    let button = |h: &mut H, x: f32, y: f32, pressed| {
        h.event(egui::Event::PointerMoved(egui::pos2(x, y)));
        h.event(egui::Event::PointerButton {
            pos: egui::pos2(x, y),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(2);
    };
    let views = |h: &H| {
        let all = h.state().scope.test_extents();
        all.iter().map(|v| v.0).collect::<Vec<_>>()
    };
    let before = views(&h);
    let range = [600.0, 850.0].map(|x| time_at(&mut h, x));
    button(&mut h, 600.0, 340.0, true);
    for x in [700.0, 800.0, 850.0] {
        h.event(egui::Event::PointerMoved(egui::pos2(x, 430.0)));
        h.run_steps(2);
    }
    shot(&mut h, "7c_rectangle.png");
    button(&mut h, 850.0, 430.0, false);
    h.run_steps(4);
    let shown = time_at(&mut h, 1200.0) - time_at(&mut h, 900.0);
    let expected = (range[1] - range[0]) * 300.0 / 766.0;
    assert!((shown / expected - 1.0).abs() < 0.1, "{shown} {expected}");
    let after = views(&h);
    assert_eq!(after[0], before[0]);
    assert!(after[4].div < before[4].div * 0.7 && !after[4].auto);
    shot(&mut h, "7d_zoomed_in.png");
    for pressed in [true, false, true, false] {
        h.event(egui::Event::PointerButton {
            pos: egui::pos2(900.0, 400.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(4);
    assert_eq!(views(&h), before);
    let again = time_at(&mut h, 1200.0) - time_at(&mut h, 900.0);
    assert!((again - full).abs() < 0.01, "{full} {again}");
    // A second single capture after the first.
    click(&mut h, "Start");
    assert_ne!(h.state().scope.test_state().1, State::Done);
    wait(&mut h, "second capture", |a| {
        a.scope.test_state() == (Mode::Single, State::Done)
    });

    // Fast capture: speed rises through 500 rpm at time 0.
    click(&mut h, "Fast capture");
    h.state_mut().scope.test_fast(2, 500.0);
    click(&mut h, "Start");
    wait(&mut h, "fast capture", |a| {
        a.shared.status == "Fast capture complete"
    });
    let p = h.state().scope.test_picture();
    assert_eq!(p.len(), crate::fast::SAMPLES);
    assert_eq!(p[crate::fast::BEFORE].t, 0.0);
    assert!(
        p[199].values[2] < 500.0 && p[200].values[2] >= 500.0,
        "{:?}",
        &p[199..201]
    );
    assert!((p[999].t - 799.0 / 16_000.0).abs() < 1e-9);
    shot(&mut h, "12_fast.png");
    // Light and dark can be chosen; the desktop decides otherwise.
    let theme = |h: &mut H, wanted| {
        h.state_mut().settings.theme = wanted;
        h.run_steps(4);
        h.ctx.theme()
    };
    use egui::{Theme, ThemePreference};
    assert_eq!(h.ctx.theme(), Theme::Dark);
    h.state()
        .system_dark
        .store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(theme(&mut h, ThemePreference::System), Theme::Light);
    shot(&mut h, "15_light_plot.png");
    click(&mut h, "Parameters");
    shot(&mut h, "15b_light_parameters.png");
    click(&mut h, "Plot");
    assert_eq!(theme(&mut h, ThemePreference::Dark), Theme::Dark);
    h.state()
        .system_dark
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(theme(&mut h, ThemePreference::Light), Theme::Light);
    assert_eq!(theme(&mut h, ThemePreference::System), Theme::Dark);
    // Again, with the same settings and more than once.
    for _ in 0..2 {
        click(&mut h, "Start");
        assert_eq!(
            h.state().shared.status,
            "Fast capture waits for its trigger"
        );
        // The curves grow while the samples are still being read.
        let len = |a: &App| a.scope.test_picture().len();
        wait(&mut h, "first samples", |a| len(a) < crate::fast::SAMPLES);
        let some = len(h.state());
        wait(&mut h, "more samples", |a| len(a) > some);
        shot(&mut h, "12b_reading.png");
        wait(&mut h, "next fast capture", |a| {
            a.shared.status == "Fast capture complete"
        });
        let p = h.state().scope.test_picture();
        assert!(p[199].values[2] < 500.0 && p[200].values[2] >= 500.0);
    }

    // Error, speeds and current sit in three plots and use their height.
    let on_screen = |h: &H| {
        let all = h.state().scope.test_extents();
        assert_eq!(all.len(), 4);
        assert_eq!((all[1].0.div, all[1].0.bias), (all[2].0.div, all[2].0.bias));
        assert!(
            all.iter()
                .all(|(_, a, b)| *a >= -5.0 && *b <= 5.0 && b - a > 1.0),
            "{all:?}"
        );
        all.iter().map(|v| v.0.plot as usize).collect::<Vec<_>>()
    };
    assert_eq!(on_screen(&h), [0, 1, 1, 2]);
    click(&mut h, "One plot");
    on_screen(&h);
    shot(&mut h, "13_one_plot.png");
    click(&mut h, "Split");
    click(&mut h, "Speed loop");
    shot(&mut h, "14_preset.png");
    click(&mut h, "All three");

    // A level that is never reached keeps waiting until it is stopped.
    h.state_mut().scope.test_fast(2, 5000.0);
    click(&mut h, "Start");
    std::thread::sleep(Duration::from_millis(400));
    h.run_steps(3);
    assert!(h.query_by_label("Waiting for trigger").is_some());
    click(&mut h, "Stop");
    assert!(h.query_by_label("Start").is_some());
    click(&mut h, "Alarms");
    shot(&mut h, "8_alarms.png");
}

/// Real exports, given as a colon separated list in `JMC_EXPORTS`.
#[test]
fn real_exports_survive_open_and_save() {
    let list = std::env::var("JMC_EXPORTS").unwrap_or_default();
    let Some(mut h) = open() else { return };
    let out = std::env::temp_dir().join(format!("ihsv-drive-tool-rt-{}.xml", std::process::id()));
    let mut failed = false;
    for path in list.split(':').filter(|p| !p.is_empty()).map(Path::new) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let original = std::fs::read(path).unwrap();
        let source = ParamFile::load(path).unwrap();
        // Exports of older versions of JMC's program.
        let older = !String::from_utf8_lossy(&original).contains("<SystemConfig");
        let App { params, shared, .. } = h.state_mut();
        let mut step = |what: &str, good: bool, detail: &str| {
            println!(
                "{name:32} {what:34} {} {detail}",
                if good { "ok" } else { "DIFFERENT" }
            );
            failed |= !good;
        };

        // 1. Open and save without a change.
        params.open(path, shared);
        if older {
            assert!(
                shared.status.ends_with("No usable value for P00-42"),
                "{name}: {}",
                shared.status
            );
        } else {
            assert!(!shared.is_error, "{name}: {}", shared.status);
        }
        params.save(&out, shared);
        assert!(!shared.is_error, "{name}: {}", shared.status);
        step(
            "open + save: same bytes",
            std::fs::read(&out).unwrap() == original,
            "",
        );

        // 2. One edit changes one line, and undoing it restores the file.
        let old = params.test_value("P02-03").unwrap();
        params.test_edit("P02-03", if old == "12.3" { "12.4" } else { "12.3" });
        params.save(&out, shared);
        let edited = std::fs::read_to_string(&out).unwrap();
        let text = String::from_utf8(original.clone()).unwrap();
        let changed = edited
            .lines()
            .zip(text.lines())
            .filter(|(a, b)| a != b)
            .count();
        step(
            "one edit: one line changed",
            changed == 1 && edited.lines().count() == text.lines().count(),
            "",
        );
        params.test_edit("P02-03", &old);
        params.save(&out, shared);
        step(
            "edit undone: same bytes",
            std::fs::read(&out).unwrap() == original
                || older && {
                    // They hold 100 where this program writes 100,0.
                    let saved = ParamFile::load(&out).unwrap();
                    let same =
                        |(a, b): (&model::Param, &model::Param)| a.file_value == b.file_value;
                    saved.params.iter().zip(&source.params).all(same)
                },
            &format!("(P02-03 = {old})"),
        );

        // The older files store this one in steps of 1 instead of 0.1.
        if older {
            params.test_edit("P02-02", "5.0");
            let before = std::fs::read(&out).unwrap();
            params.save(&out, shared);
            step(
                "other decimals: refused",
                shared.status.contains("P02-02") && std::fs::read(&out).unwrap() == before,
                "",
            );
            params.test_discard();
        }

        // 3. Through a simulated drive holding these values, over Modbus.
        let mut regs = params.simulated_registers();
        regs.extend(
            source
                .params
                .iter()
                .map(|p| (p.address, p.encode(p.file_value.unwrap()).unwrap())),
        );
        shared.info("connecting");
        shared.send(Command::Attach(Box::new(SimDrive::new(regs)), 1));
        wait(&mut h, "read", |a| {
            a.shared.status.contains("parameters read")
        });
        let App { params, shared, .. } = h.state_mut();
        let status = shared.status.clone();
        params.save(&out, shared);
        let saved = ParamFile::load(&out).unwrap();
        let lookup: std::collections::HashMap<_, _> = saved
            .params
            .iter()
            .map(|p| (p.code.clone(), p.file_value))
            .collect();
        let wrong: Vec<_> = source
            .params
            .iter()
            .filter(|p| lookup.get(&p.code) != Some(&p.file_value))
            // Placeholders are not read; there the older files differ from today's.
            .filter(|p| !(older && params.test_is_unused(&p.code)))
            .map(|p| p.code.as_str())
            .collect();
        step(
            "drive read + save: same values",
            wrong.is_empty() && (older || source.params.len() == saved.params.len()),
            &format!("({status}; {} in file) {wrong:?}", source.params.len()),
        );
        shared.send(Command::Disconnect);
        wait(&mut h, "disconnect", |a| a.shared.link == Link::Down);
        assert_eq!(
            std::fs::read(path).unwrap(),
            original,
            "original file was touched"
        );
    }
    let _ = std::fs::remove_file(out);
    assert!(!failed);
    if !list.is_empty() {
        // Leave one export open for a picture.
        let App { params, shared, .. } = h.state_mut();
        params.open(Path::new(list.split(':').next().unwrap()), shared);
        params.test_find("P06-2");
        h.run_steps(3);
        shot(&mut h, "9_export.png");
    }
}

#[test]
fn risky_changes_need_extra_consent() {
    let Some(mut h) = open() else { return };
    connect(&mut h);
    let unlock = "Unlock motor and factory data";

    // Keep locked, then really unlock. Unlocking also shows the rows.
    click(&mut h, unlock);
    shot(&mut h, "10_unlock.png");
    click(&mut h, "Keep locked");
    assert!(!h.state().params.test_unlocked());
    click(&mut h, unlock);
    click(&mut h, "Unlock");
    assert!(h.state().params.test_unlocked());
    assert!(h.query_by_label("P00-05").is_some());

    // The write button stays off until the risk is accepted.
    h.state_mut().params.test_edit("P00-05", "4");
    h.run_steps(2);
    click(&mut h, "Write 1 change…");
    shot(&mut h, "11_risky.png");
    click(&mut h, "Write to drive");
    assert!(h.state().params.has_edits());
    assert_eq!(h.state().shared.status, "124 parameters read");
    click(&mut h, "I have a backup and want to change these values");
    click(&mut h, "Write to drive");
    wait(&mut h, "write", |a| {
        !a.params.has_edits() && a.shared.status.contains("written and checked")
    });
    assert_eq!(h.state().params.test_value("P00-05").as_deref(), Some("4"));

    // Consent does not carry over, and locking drops protected changes.
    h.state_mut().params.test_edit("P00-05", "5");
    h.run_steps(2);
    click(&mut h, "Write 1 change…");
    click(&mut h, "Write to drive");
    assert!(h.state().params.has_edits());
    click(&mut h, "Cancel");
    click(&mut h, unlock);
    assert!(!h.state().params.has_edits() && !h.state().params.test_unlocked());
}

#[test]
fn motor_and_alarms() {
    let Some(mut h) = open() else { return };
    let mut sim = SimDrive::new(h.state().params.simulated_registers());
    sim.alarms[2] = 1 << 11;
    sim.alarms[6] = 1 << 15;
    // The CI does not have the file with the names.
    h.state_mut()
        .alarm_bits
        .insert((2027, 11), "AL.420".to_owned());
    h.state().shared.send(Command::Attach(Box::new(sim), 1));
    let motor = |a: &App| a.drive_state.and_then(|s| s.motor_on());
    wait(&mut h, "state", |a| {
        motor(a) == Some(true) && a.shared.status.contains("parameters read")
    });
    click(&mut h, "Alarms");
    assert!(h.query_by_label("Motor on").is_some());
    assert!(
        h.query_by_label("Unknown alarm (register 2031, bit 15)")
            .is_some()
    );
    shot(&mut h, "18_active_alarm.png");

    // Clearing asks first, and Cancel sends nothing.
    click(&mut h, "Clear alarms");
    shot(&mut h, "19_clear_alarms.png");
    click(&mut h, "Cancel");
    assert_eq!(h.state().drive_state.unwrap().active().count(), 2);
    click(&mut h, "Clear alarms");
    click(&mut h, "Clear");
    wait(&mut h, "cleared", |a| a.shared.status == "Alarms cleared");
    assert!(h.query_by_label("No active alarm").is_some());

    // Off at once, on only after a question.
    click(&mut h, "Switch motor off");
    wait(&mut h, "off", |a| motor(a) == Some(false));
    assert!(h.query_by_label("Motor off").is_some());
    assert!(h.query_by_label("Switch motor off").is_none());
    click(&mut h, "Switch motor on");
    shot(&mut h, "20_motor_on.png");
    assert_eq!(motor(h.state()), Some(false));
    click(&mut h, "Switch on");
    wait(&mut h, "on", |a| motor(a) == Some(true));
    assert!(h.query_by_label("Switch motor on").is_none());

    // The state also comes while live values are measured.
    click(&mut h, "Plot");
    click(&mut h, "Start");
    h.state_mut().drive_state = None;
    wait(&mut h, "state beside live values", |a| {
        motor(a) == Some(true)
    });
    click(&mut h, "Switch motor off");
    wait(&mut h, "off", |a| motor(a) == Some(false));
    click(&mut h, "Disconnect");
    wait(&mut h, "disconnected", |a| a.shared.link == Link::Down);
    assert!(h.state().shared.status.contains("still switched off"));
}

#[test]
fn backs_up_and_restores() {
    let Some(mut h) = open() else { return };
    let dir = std::env::temp_dir().join(format!("ihsv-restore-{}", std::process::id()));
    h.state_mut().backups = Some(dir.clone());
    let address = |h: &H, code: &str| h.state().params.test_address(code);
    let (level, gain) = (address(&h, "P01-03"), address(&h, "P02-00"));
    let odd = address(&h, "P06-23");
    let mut regs = h.state().params.simulated_registers();
    // As one real drive has it: far outside JMC's limits.
    regs.iter_mut().find(|r| r.0 == odd).unwrap().1 = 638;
    let attach = |h: &mut H, regs: &[(u16, u16)]| {
        let mut sim = SimDrive::new(regs.iter().copied());
        sim.linked = Some((level, gain));
        h.state_mut().shared.info("connecting");
        h.state().shared.send(Command::Attach(Box::new(sim), 1));
        wait(h, "read all", |a| {
            a.shared.status.contains("parameters read")
        });
    };
    let write = |h: &mut H, button: &str| {
        click(h, button);
        h.state_mut().shared.info("Writing");
        click(h, "Write to drive");
        wait(h, "written", |a| a.shared.status.contains("checked"));
    };
    let values = |h: &H, codes: &[&str]| -> Vec<String> {
        let one = |c: &&str| h.state().params.test_value(c).unwrap();
        codes.iter().map(one).collect()
    };
    let codes = ["P01-03", "P02-00", "P02-03", "P00-05"];

    // No folder, no backup, no writing.
    std::fs::write(&dir, "in the way").unwrap();
    attach(&mut h, &regs);
    assert!(h.state().shared.status.contains("writing is blocked"));
    h.state_mut().params.test_edit("P02-03", "50");
    h.run_steps(3);
    click(&mut h, "Write 1 change…");
    assert!(h.query_by_label("Write to drive").is_none());
    std::fs::remove_file(&dir).unwrap();

    // One backup, and not another one for the same values.
    attach(&mut h, &regs);
    attach(&mut h, &regs);
    let files = crate::backup::list(&dir);
    assert_eq!(files.len(), 1, "{files:?}");
    let original = std::fs::read(&files[0]).unwrap();
    let before = values(&h, &codes);

    // Change a gain, and a level that changes another gain by itself.
    h.state_mut().params.test_edit("P01-03", "15");
    h.state_mut().params.test_edit("P02-03", "50");
    h.run_steps(3);
    write(&mut h, "Write 2 changes…");
    let changed = values(&h, &codes);
    assert!((0..3).all(|i| changed[i] != before[i]), "{changed:?}");

    // Restoring takes a second round, as the level changes the gain again.
    click(&mut h, "Restore backup");
    shot(&mut h, "21_restore.png");
    let name = files[0].file_stem().unwrap().to_string_lossy().into_owned();
    click(&mut h, &name);
    assert_eq!(
        h.state().shared.status,
        "3 values staged, nothing is written yet"
    );
    shot(&mut h, "22_restore_staged.png");
    write(&mut h, "Write 3 changes…");
    while h.state().params.has_edits() {
        assert!(h.state().shared.status.contains("Write once more"));
        write(&mut h, "Write 1 change…");
    }
    assert!(h.state().shared.status.contains("Backup restored"));
    assert_eq!(values(&h, &codes), before);

    // Another drive gets its own backup, and the first stays as it was.
    regs.iter_mut().find(|r| r.0 == gain).unwrap().1 += 1;
    attach(&mut h, &regs);
    assert_eq!(crate::backup::list(&dir).len(), 2);
    assert_eq!(std::fs::read(&files[0]).unwrap(), original);
    std::fs::remove_dir_all(dir).unwrap();
}
