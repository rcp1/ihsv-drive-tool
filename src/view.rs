// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Vertical scaling as on an oscilloscope: every plot is ten divisions high
//! and every signal has its own size and position in it.

use serde::{Deserialize, Serialize};

/// The screen reaches from `-HALF` to `HALF` divisions.
pub const HALF: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// Units per division.
    pub div: f64,
    /// Where the signal's zero sits, in divisions above the middle.
    pub bias: f64,
    /// Follow the signal's size. Any manual change ends this.
    pub auto: bool,
    pub plot: Quantity,
}

/// Each quantity has its own plot. The user may sort signals differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quantity {
    Position,
    Speed,
    Torque,
    Other,
}

impl Quantity {
    pub const ALL: [Self; 4] = [Self::Position, Self::Speed, Self::Torque, Self::Other];

    pub fn name(self) -> &'static str {
        match self {
            Self::Position => "Position",
            Self::Speed => "Speed",
            Self::Torque => "Torque",
            Self::Other => "Other",
        }
    }

    fn of(name: &str, unit: &str) -> Self {
        let name = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        if unit == "rpm" {
            Self::Speed
        } else if has(&["torque", "current"]) {
            Self::Torque
        } else if has(&["position", "pulse command", "encoder"]) {
            Self::Position
        } else {
            Self::Other
        }
    }
}

/// Signals with the same key share one scale. A position error is far smaller
/// than the position itself, so it gets its own.
pub fn scale_key(name: &str, unit: &str) -> String {
    let name = name.to_lowercase();
    let error = name.contains("error") || name.contains("deviation");
    format!("{unit}{}", if error { " error" } else { "" })
}

impl View {
    pub fn new(name: &str, unit: &str) -> Self {
        let div = match unit {
            "rpm" => 500.0,
            "%" | "％" => 50.0,
            "V" => 10.0,
            "A" => 1.0,
            _ => 100.0,
        };
        Self {
            div,
            bias: 0.0,
            auto: true,
            plot: Quantity::of(name, unit),
        }
    }

    pub fn to_screen(self, value: f64) -> f64 {
        value / self.div + self.bias
    }

    pub fn to_value(self, y: f64) -> f64 {
        (y - self.bias) * self.div
    }

    /// Next size in the 1-2-5 series, `up` for more units per division.
    pub fn step(&mut self, up: bool) {
        self.div = if up {
            nice(self.div * 1.001)
        } else {
            // A nice number halved or divided by 2.5 is at most one step away.
            let half = nice(self.div / 2.51);
            let next = nice(half * 1.001);
            if next < self.div * 0.999 { next } else { half }
        }
        .clamp(1e-4, 1e9);
    }
}

/// Steps for automatic scales: fine enough to use most of the plot.
const FINE: [f64; 23] = [
    1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6, 1.8, 2.0, 2.2, 2.5, 2.8, 3.0, 3.5, 4.0, 4.5, 5.0, 5.5, 6.0,
    7.0, 8.0, 9.0, 10.0,
];

/// Smallest number of the series 1, 2, 5, 10, 20 … that is at least `x`.
fn nice(x: f64) -> f64 {
    round_up(x, &[1.0, 2.0, 5.0, 10.0])
}

fn round_up(x: f64, series: &[f64]) -> f64 {
    let base = 10_f64.powf(x.log10().floor());
    series
        .iter()
        .map(|m| m * base)
        .find(|v| *v >= x * (1.0 - 1e-9))
        .unwrap_or(base * 10.0)
}

/// Short axis number: 20000 becomes 20k.
pub fn short(value: f64, div: f64) -> String {
    let (factor, suffix) = match div {
        d if d >= 1e6 => (1e6, "M"),
        d if d >= 1e3 => (1e3, "k"),
        _ => (1.0, ""),
    };
    // As many decimals as the step itself needs, at most two digits.
    let step = div / factor;
    let first = (-step.log10().floor()).max(0.0);
    let exact = |d: f64| {
        let n = step * 10_f64.powf(d);
        (n - n.round()).abs() < 1e-6
    };
    let decimals = if exact(first) { first } else { first + 1.0 }.min(5.0) as usize;
    // Avoids "-0".
    let v = value / factor + 0.0;
    let v = if v.abs() < div / factor * 1e-6 {
        0.0
    } else {
        v
    };
    format!("{v:.decimals$}{suffix}")
}

/// What auto scaling needs to know about a signal.
pub struct Extent {
    /// See [`scale_key`].
    pub key: String,
    pub low: f64,
    pub high: f64,
    /// Smallest difference the signal can show.
    pub resolution: f64,
}

impl Extent {
    fn div(&self, height: f64) -> f64 {
        let span = self.high - self.low;
        let wanted = if span > 0.0 {
            span / height
        } else {
            self.low.abs() / 4.0
        };
        round_up(wanted.max(self.resolution), &FINE)
    }
}

/// Size and position for every signal over the full height. Signals with the
/// same key share both, so command and feedback stay comparable.
pub fn fit(signals: &[Extent]) -> Vec<(f64, f64)> {
    signals
        .iter()
        .map(|s| {
            let same = || signals.iter().filter(|o| o.key == s.key);
            let all = Extent {
                key: String::new(),
                low: same().map(|o| o.low).fold(f64::INFINITY, f64::min),
                high: same().map(|o| o.high).fold(f64::NEG_INFINITY, f64::max),
                resolution: s.resolution,
            };
            let div = all.div(HALF * 2.0 - 1.1);
            let bias = -f64::midpoint(all.low, all.high) / div;
            // Whole divisions give round numbers on the axis. The margin of
            // half a division above and below leaves room for it.
            (div, bias.round())
        })
        .collect()
}

/// Whether an automatic view should change: the signal leaves the screen or
/// has become much smaller. In between it stays, so the picture is calm.
pub fn outgrown(view: View, signal: &Extent, wanted: (f64, f64)) -> bool {
    view.to_screen(signal.low) < -HALF
        || view.to_screen(signal.high) > HALF
        || wanted.0 < view.div * 0.8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(key: &str, low: f64, high: f64) -> Extent {
        Extent {
            key: key.into(),
            low,
            high,
            resolution: 0.1,
        }
    }

    fn view(div: f64, bias: f64) -> View {
        View {
            div,
            bias,
            ..View::new("", "")
        }
    }

    #[test]
    fn fit_uses_the_height_and_keeps_equal_signals_comparable() {
        let s = [
            signal("rpm", -1500.0, 1500.0),
            signal("rpm", -1490.0, 1510.0),
            signal("%", -3.0, 9.0),
            signal("bit", 24_340.0, 24_348.0),
            signal("KHz", -72.0, 71.0),
            signal("A", 0.0, 9.01),
            signal("V", 39.0, 39.0),
        ];
        let f = fit(&s);
        assert_eq!(f[0], f[1]);
        for (s, f) in s.iter().zip(&f) {
            let v = view(f.0, f.1);
            let (a, b) = (v.to_screen(s.low), v.to_screen(s.high));
            assert!(a >= -HALF && b <= HALF, "{} {a} {b}", s.key);
            assert!(s.low == s.high || b - a > 7.4, "{}: {a} {b}", s.key);
            assert!(!outgrown(v, s, *f));
        }
        let small = signal("%", 0.0, 1.0);
        assert!(outgrown(
            view(50.0, 0.0),
            &small,
            fit(&[signal("%", 0.0, 1.0)])[0]
        ));
        assert!(outgrown(view(0.1, 0.0), &small, (0.2, 0.0)));
    }

    #[test]
    fn signals_are_sorted_by_quantity() {
        for (name, unit, plot) in [
            ("Position follow error", "bit", Quantity::Position),
            ("Pulse command input frequency", "KHz", Quantity::Position),
            ("Location instruction input speed", "rpm", Quantity::Speed),
            ("Velocity feedback filtering", "rpm", Quantity::Speed),
            ("Current instruction", "%", Quantity::Torque),
            ("Torque feedback", "％", Quantity::Torque),
            ("DC Bus Voltage", "V", Quantity::Other),
        ] {
            assert_eq!(View::new(name, unit).plot, plot, "{name}");
        }
        assert_ne!(
            scale_key("Position deviation pulse number", "bit"),
            scale_key("Position feedback", "bit")
        );
    }

    #[test]
    fn axis_numbers_are_short() {
        assert_eq!(short(-60_000.0, 20_000.0), "-60k");
        assert_eq!(short(1500.0, 500.0), "1500");
        assert_eq!(short(3600.0, 1200.0), "3.6k");
        assert_eq!(short(0.75, 0.25), "0.75");
        assert_eq!(short(-0.0, 0.5), "0.0");
        assert_eq!(short(0.25, 0.05), "0.25");
    }

    #[test]
    fn sizes_follow_1_2_5() {
        let mut v = view(1.0, 0.0);
        let mut steps = |up, n| {
            (0..n)
                .map(|_| {
                    v.step(up);
                    v.div
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(steps(true, 4), [2.0, 5.0, 10.0, 20.0]);
        assert_eq!(steps(false, 5), [10.0, 5.0, 2.0, 1.0, 0.5]);
        let mut v = view(7.0, 0.0);
        v.step(false);
        assert_eq!(v.div, 5.0);
        let v = view(50.0, -2.0);
        assert_eq!(v.to_value(v.to_screen(123.0)), 123.0);
    }
}
