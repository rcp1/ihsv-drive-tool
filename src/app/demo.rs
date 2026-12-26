// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Records the pictures for the animation in the README, with the simulated
//! drive. Only on request, see `tools/record_demo.sh`.

use super::tests::{H, open};
use super::*;
use egui_kittest::kittest::Queryable;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(100);

struct Film {
    h: H,
    dir: PathBuf,
    frames: usize,
    next: Instant,
    mouse: egui::Pos2,
}

impl Film {
    /// One picture, in step with the drive, which runs in real time.
    fn frame(&mut self) {
        self.h.run_steps(6);
        let picture = self.h.render().expect("render");
        let name = format!("{:04}.png", self.frames);
        picture.save(self.dir.join(name)).unwrap();
        self.frames += 1;
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
        self.next = Instant::now().max(self.next) + FRAME;
    }

    fn pause(&mut self, seconds: f32) {
        for _ in 0..(seconds * 10.0) as usize {
            self.frame();
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(self.h.state()) {
            assert!(Instant::now() < end, "timed out: {what}");
            self.frame();
        }
    }

    fn go(&mut self, to: egui::Pos2, frames: usize) {
        let from = self.mouse;
        for i in 1..=frames {
            let t = i as f32 / frames as f32;
            // Starts and stops gently.
            self.mouse = from + (to - from) * (t * t * (3.0 - 2.0 * t));
            self.h.event(egui::Event::PointerMoved(self.mouse));
            self.frame();
        }
    }

    fn button(&mut self, pressed: bool) {
        self.h.event(egui::Event::PointerButton {
            pos: self.mouse,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        self.h.run_steps(1);
    }

    fn click(&mut self, label: &str) {
        let at = self.h.get_by_label(label).rect().center();
        self.go(at, 6);
        self.button(true);
        self.button(false);
        self.pause(0.4);
    }
}

#[test]
fn record_demo() {
    let Some(dir) = std::env::var_os("JMC_DEMO").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = open().expect("JMC files");
    h.state_mut().settings.port = SIMULATED.into();
    h.state_mut().scope.test_fast(2, 500.0);
    h.run_steps(5);
    let mut f = Film {
        h,
        dir,
        frames: 0,
        next: Instant::now(),
        mouse: egui::pos2(640.0, 420.0),
    };
    // Connect and change one parameter.
    f.pause(0.6);
    f.click("Connect");
    f.until("read", |a| a.shared.status.contains("parameters read"));
    f.pause(0.8);
    f.h.state_mut().params.test_edit("P02-03", "45.0");
    f.pause(1.0);
    f.click("Write 1 change…");
    f.pause(1.0);
    f.click("Write to drive");
    f.until("written", |a| {
        !a.params.has_edits() && a.shared.status.contains("parameters read")
    });
    f.pause(0.8);
    // Watch live values.
    f.click("Plot");
    f.click("Position, speed, torque");
    f.click("Start");
    f.pause(4.0);
    f.click("Stop");
    // Capture fast and zoom in.
    f.click("Fast capture");
    f.click("Start");
    f.until("captured", |a| a.shared.status == "Fast capture complete");
    f.pause(0.8);
    f.go(egui::pos2(600.0, 330.0), 6);
    f.button(true);
    f.go(egui::pos2(860.0, 470.0), 10);
    f.button(false);
    f.pause(2.5);
    println!("{} pictures", f.frames);
}
