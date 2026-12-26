// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Numbers that tell whether a move got better than the one before.

use crate::model::Channel;
use crate::scope::Sample;
use crate::view::scale_key;

/// Something worth comparing: a signal, or the difference of two.
#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    pub name: String,
    pub unit: String,
    pub decimals: usize,
    column: usize,
    minus: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    /// Largest distance from zero.
    pub peak: f64,
    pub rms: f64,
}

/// Errors and torques. Speeds count by how far they are from their command;
/// the size of a position or speed itself says nothing about tuning.
pub fn measures(columns: &[Channel]) -> Vec<Measure> {
    let lower: Vec<String> = columns.iter().map(|c| c.name.to_lowercase()).collect();
    let command = |n: &str| n.contains("command") || n.contains("instruction");
    let feedback =
        |n: &str| (n.contains("feedback") && !n.contains("filter")) || n == "motor speed";
    let speed = |wanted: &dyn Fn(&str) -> bool| {
        (0..columns.len()).find(|i| columns[*i].unit == "rpm" && wanted(&lower[*i]))
    };
    let mut out = Vec::new();
    for (i, c) in columns.iter().enumerate() {
        let n = &lower[i];
        let torque = n.contains("torque") || n.contains("current");
        if scale_key(&c.name, &c.unit).ends_with(" error")
            || (torque && (command(n) || feedback(n)))
        {
            out.push(Measure {
                name: c.name.clone(),
                unit: c.unit.clone(),
                decimals: c.decimals.into(),
                column: i,
                minus: None,
            });
        }
    }
    if let (Some(command), Some(feedback)) = (speed(&command), speed(&feedback)) {
        out.push(Measure {
            name: "Speed error".into(),
            unit: "rpm".into(),
            decimals: columns[feedback].decimals.into(),
            column: command,
            minus: Some(feedback),
        });
    }
    out
}

impl Measure {
    /// Size between two times, or nothing without samples there.
    pub fn size(&self, picture: &[Sample], (from, to): (f64, f64)) -> Option<Size> {
        let (mut peak, mut sum, mut count) = (0.0_f64, 0.0, 0.0);
        for s in picture.iter().filter(|s| s.t >= from && s.t <= to) {
            let v = s.values[self.column] - self.minus.map_or(0.0, |m| s.values[m]);
            peak = peak.max(v.abs());
            sum += v * v;
            count += 1.0;
        }
        (count > 0.0).then(|| Size {
            peak,
            rms: (sum / count).sqrt(),
        })
    }
}

/// Time that both pictures and the screen have in common.
pub fn common(a: &[Sample], b: &[Sample], shown: (f64, f64)) -> Option<(f64, f64)> {
    let from = shown.0.max(a.first()?.t).max(b.first()?.t);
    let to = shown.1.min(a.last()?.t).min(b.last()?.t);
    (to > from).then_some((from, to))
}

/// Change in percent, if it can be told.
pub fn change(before: f64, now: f64) -> Option<f64> {
    (before.abs() > 1e-9).then_some((now / before - 1.0) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(name: &str, unit: &str) -> Channel {
        Channel {
            code: String::new(),
            name: name.into(),
            unit: unit.into(),
            about: String::new(),
            address: 0,
            wide: false,
            signed: true,
            decimals: 1,
        }
    }

    fn picture(values: &[[f64; 3]]) -> Vec<Sample> {
        let sample = |(i, v): (usize, &[f64; 3])| Sample {
            t: i as f64,
            values: v.to_vec(),
        };
        values.iter().enumerate().map(sample).collect()
    }

    #[test]
    fn errors_and_torques_only() {
        let names = |c: &[Channel]| {
            let all = measures(c).into_iter().map(|m| m.name);
            all.collect::<Vec<_>>()
        };
        let fast = [
            channel("Position instruction", "bit"),
            channel("Position follow error", "bit"),
            channel("Speed instruction", "rpm"),
            channel("Speed feedback filtered", "rpm"),
            channel("Speed feedback", "rpm"),
            channel("Current feedback", "%"),
        ];
        assert_eq!(
            names(&fast),
            ["Position follow error", "Current feedback", "Speed error"]
        );
        assert_eq!(names(&fast[..4]), ["Position follow error"]);
        let live = [
            channel("Position deviation pulse number", "pulses"),
            channel("Speed Control Command", "rpm"),
            channel("Motor speed", "rpm"),
            channel("Peak torque", "%"),
        ];
        assert_eq!(
            names(&live),
            ["Position deviation pulse number", "Speed error"]
        );
    }

    #[test]
    fn sizes_over_the_common_time() {
        let columns = [
            channel("Position follow error", "bit"),
            channel("Speed instruction", "rpm"),
            channel("Speed feedback", "rpm"),
        ];
        let m = measures(&columns);
        let a = picture(&[[9.0, 0.0, 0.0], [3.0, 10.0, 7.0], [-4.0, 10.0, 14.0]]);
        let size = m[0].size(&a, (0.5, 5.0)).unwrap();
        assert_eq!(size.peak, 4.0);
        assert!((size.rms - 12.5_f64.sqrt()).abs() < 1e-12);
        assert_eq!(m[1].size(&a, (0.5, 5.0)).unwrap().peak, 4.0);
        assert_eq!(m[0].size(&a, (5.0, 6.0)), None);
        assert_eq!(common(&a, &a[..2], (-1.0, 9.0)), Some((0.0, 1.0)));
        assert_eq!(common(&a, &[], (-1.0, 9.0)), None);
        assert_eq!(common(&a, &a, (7.0, 9.0)), None);
        assert_eq!(change(4.0, 3.0), Some(-25.0));
        assert_eq!(change(0.0, 3.0), None);
    }
}
