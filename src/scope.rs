// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Trigger logic. It works on samples from any source.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Rolling data kept in seconds, so a longer window can show the past.
pub const HISTORY: f64 = 300.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edge {
    Rising,
    Falling,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Newest data scrolls through, no trigger.
    Roll,
    /// Shows a new picture for every trigger.
    Normal,
    /// Stops after the first trigger.
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Trigger {
    pub channel: usize,
    pub level: f64,
    pub edge: Edge,
    /// Shown time in seconds.
    pub window: f64,
    /// Share of the window before the trigger, 0 to 1.
    pub pre: f64,
}

impl Trigger {
    fn hit(&self, a: f64, b: f64) -> bool {
        let up = a < self.level && b >= self.level;
        let down = a > self.level && b <= self.level;
        match self.edge {
            Edge::Rising => up,
            Edge::Falling => down,
            Edge::Both => up || down,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Collecting the part before the trigger.
    Filling,
    Armed,
    Triggered,
    /// Single capture finished.
    Done,
}

pub struct Scope {
    pub mode: Mode,
    pub trigger: Trigger,
    state: State,
    buffer: VecDeque<Sample>,
    trigger_time: f64,
    /// Finished capture. Time 0 is the trigger.
    capture: Vec<Sample>,
}

impl Scope {
    pub fn new(mode: Mode, trigger: Trigger) -> Self {
        Self {
            mode,
            trigger,
            state: State::Filling,
            buffer: VecDeque::new(),
            trigger_time: 0.0,
            capture: Vec::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn capture(&self) -> &[Sample] {
        &self.capture
    }

    pub fn buffer(&self) -> impl Iterator<Item = &Sample> {
        self.buffer.iter()
    }

    /// Starts over and waits for a new trigger. The last picture stays.
    pub fn arm(&mut self) {
        self.state = State::Filling;
        self.buffer.clear();
    }

    /// Forgets everything, for example after the channels changed.
    pub fn clear(&mut self) {
        self.arm();
        self.capture.clear();
    }

    pub fn push(&mut self, sample: Sample) {
        if self.mode != Mode::Roll && self.state == State::Done {
            return;
        }
        let now = sample.t;
        let ch = self.trigger.channel;
        let previous = self.buffer.back().and_then(|s| s.values.get(ch)).copied();
        let current = sample.values.get(ch).copied();
        self.buffer.push_back(sample);
        let pre = self.trigger.window * self.trigger.pre;
        if self.mode == Mode::Roll {
            self.drop_before(now - self.trigger.window.max(HISTORY));
            return;
        }
        if self.state == State::Filling && now - self.buffer[0].t >= pre {
            self.state = State::Armed;
        }
        if self.state == State::Armed
            && let (Some(a), Some(b)) = (previous, current)
            && self.trigger.hit(a, b)
        {
            self.state = State::Triggered;
            self.trigger_time = now;
        }
        if self.state == State::Triggered {
            if now - self.trigger_time >= self.trigger.window - pre {
                let t0 = self.trigger_time;
                self.capture = self
                    .buffer
                    .iter()
                    .filter(|s| s.t >= t0 - pre)
                    .map(|s| Sample {
                        t: s.t - t0,
                        values: s.values.clone(),
                    })
                    .collect();
                self.state = if self.mode == Mode::Single {
                    State::Done
                } else {
                    State::Filling
                };
                self.drop_before(now - pre);
            }
        } else {
            self.drop_before(now - pre);
        }
    }

    /// Keeps one sample older than `t`, so the pre-trigger part is complete.
    fn drop_before(&mut self, t: f64) {
        while self.buffer.len() > 1 && self.buffer[1].t <= t {
            self.buffer.pop_front();
        }
    }
}

pub fn to_csv(names: &[String], samples: &[Sample]) -> String {
    let quote = |s: &String| format!("\"{}\"", s.replace('"', "\"\""));
    let mut out = std::iter::once("\"time_s\"".to_owned())
        .chain(names.iter().map(quote))
        .collect::<Vec<_>>()
        .join(",");
    out.push('\n');
    for s in samples {
        out.push_str(&format!("{:.6}", s.t));
        for v in &s.values {
            out.push_str(&format!(",{v}"));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mode: Mode, edge: Edge, f: impl Fn(i32) -> f64, n: i32) -> Scope {
        let mut s = Scope::new(
            mode,
            Trigger {
                channel: 0,
                level: 5.0,
                edge,
                window: 1.0,
                pre: 0.25,
            },
        );
        for i in 0..n {
            s.push(Sample {
                t: f64::from(i) * 0.01,
                values: vec![f(i)],
            });
        }
        s
    }

    #[test]
    fn single_capture_keeps_pre_and_post_trigger() {
        let s = run(
            Mode::Single,
            Edge::Rising,
            |i| if (100..110).contains(&i) { 10.0 } else { 0.0 },
            400,
        );
        assert_eq!(s.state(), State::Done);
        let c = s.capture();
        assert!((c[0].t + 0.25).abs() < 0.011, "{}", c[0].t);
        assert!((c.last().unwrap().t - 0.75).abs() < 0.011);
        let first_high = c.iter().find(|s| s.values[0] > 5.0).unwrap();
        assert_eq!(first_high.t, 0.0);
    }

    #[test]
    fn edge_direction_matters() {
        let step_down = |i| if i < 100 { 10.0 } else { 0.0 };
        assert!(
            run(Mode::Single, Edge::Rising, step_down, 400)
                .capture()
                .is_empty()
        );
        assert!(
            !run(Mode::Single, Edge::Falling, step_down, 400)
                .capture()
                .is_empty()
        );
        assert!(
            !run(Mode::Single, Edge::Both, step_down, 400)
                .capture()
                .is_empty()
        );
    }

    #[test]
    fn normal_mode_rearms_and_buffer_stays_small() {
        let s = run(
            Mode::Normal,
            Edge::Rising,
            |i| if i % 200 == 199 { 10.0 } else { 0.0 },
            20_000,
        );
        assert!(!s.capture().is_empty());
        assert!(s.buffer.len() < 110, "{}", s.buffer.len());
        // 400 s of rolling data at 100 samples per second.
        let kept = run(Mode::Roll, Edge::Rising, f64::from, 40_000)
            .buffer
            .len();
        let limit = (HISTORY * 100.0) as usize;
        assert!((limit..=limit + 2).contains(&kept), "{kept}");
    }

    #[test]
    fn csv_quotes_names() {
        let csv = to_csv(
            &["a,\"b".into()],
            &[Sample {
                t: 0.5,
                values: vec![1.5],
            }],
        );
        assert_eq!(csv, "\"time_s\",\"a,\"\"b\"\n0.500000,1.5\n");
    }
}
