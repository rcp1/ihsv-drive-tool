// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! How the picture differs from the reference, in numbers.

use super::*;
use crate::compare;

impl ScopeTab {
    /// How the picture differs from the reference, in numbers.
    pub(super) fn comparison(&mut self, ui: &mut egui::Ui, picture: &[Sample], params: &ParamsTab) {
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
}
