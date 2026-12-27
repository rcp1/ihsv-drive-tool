// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Drawing the plots, and zooming and moving things in them with the mouse.

use super::*;

/// How near the pointer must be to grab a line, in points.
const GRAB: f32 = 6.0;

impl ScopeTab {
    fn handle_position(&self, h: Handle) -> f64 {
        match h {
            Handle::Level => self
                .trigger_view()
                .map_or(f64::NAN, |v| v.to_screen(self.level())),
            Handle::Zero(a) => self.view(a).map_or(f64::NAN, |v| v.bias.clamp(-HALF, HALF)),
        }
    }

    /// One plot per quantity, with a common time axis.
    pub(super) fn plots(&mut self, ui: &mut egui::Ui, picture: &[Sample]) {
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
        let limits = if triggered {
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
        let address = self.trigger_address();
        let channel = self.columns().iter().find(|c| c.address == address);
        let unit = channel.map_or("", |c| c.unit.as_str());
        let trigger_name = format!("Trigger at {} {unit}", self.level());
        let zoom_to = self.zoom_to;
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
                if let Some(v) = self.view_mut(c.address) {
                    (v.div, v.bias, v.auto) = (div, bias, false);
                }
            }
        }
        ui.ctx().request_repaint();
    }

    /// Whole time, and the heights from before the first rectangle.
    pub(super) fn reset_zoom(&mut self) {
        self.refit = true;
        for (address, old) in std::mem::take(&mut self.before_zoom) {
            if let Some(v) = self.view_mut(address) {
                (v.div, v.bias, v.auto) = (old.div, old.bias, old.auto);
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

    /// Lets the pointer grab the trigger level and the zero marks.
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
                    (pos.y - transform.position_from_point_y(at)).abs() < GRAB
                };
                let zeros = addresses.iter().map(|a| Handle::Zero(*a));
                let at_edge = pos.x < transform.frame().left() + 14.0;
                zeros
                    .filter(|_| at_edge)
                    .chain((self.level_plot() == Some(index)).then_some(Handle::Level))
                    .find(near)
            });
            self.hover = self.hover.or(found);
        } else if self.drag.is_none() && response.is_pointer_button_down_on() {
            self.drag = self.hover.map(|h| (h, index));
        }
        if self.drag.is_some() || self.hover.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        let (Some((h, plot)), Some(pos)) = (self.drag, pointer) else {
            return;
        };
        if plot != index {
            return;
        }
        let point = transform.value_from_position(pos);
        match h {
            Handle::Zero(address) => {
                if let Some(v) = self.view_mut(address) {
                    v.bias = (point.y.clamp(-HALF, HALF) * 20.0).round() / 20.0;
                    v.auto = false;
                    self.active = address;
                }
            }
            Handle::Level => {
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
        }
        ui.ctx().request_repaint();
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
