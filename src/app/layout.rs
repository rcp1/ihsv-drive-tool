// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Arrangement of the views: tabs that can be docked beside each other or
//! float as windows, for example to change parameters while plotting.

use super::*;
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tab {
    Parameters,
    Scope,
    Alarms,
}

const ALL: [Tab; 3] = [Tab::Parameters, Tab::Scope, Tab::Alarms];

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Parameters => "Parameters",
            Self::Scope => "Plot",
            Self::Alarms => "Alarms",
        }
    }
}

/// One view at a time.
pub fn tabs() -> DockState<Tab> {
    DockState::new(ALL.to_vec())
}

/// Plot and parameters beside each other.
pub fn side_by_side() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Scope, Tab::Alarms]);
    dock.main_surface_mut()
        .split_right(NodeIndex::root(), 0.6, vec![Tab::Parameters]);
    dock
}

/// Whether a saved arrangement still has every view once.
pub fn is_complete(dock: &DockState<Tab>) -> bool {
    dock.iter_all_tabs().count() == ALL.len() && ALL.iter().all(|tab| dock.find_tab(tab).is_some())
}

struct Views<'a> {
    app: &'a mut App,
    plot_shown: bool,
}

impl TabViewer for Views<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(("view", *tab))
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        RichText::new(tab.name()).size(15.0).into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let app = &mut *self.app;
        match tab {
            Tab::Parameters => {
                app.params.ui(ui, &mut app.shared);
                app.settings.hide_read_only = app.params.hide_read_only;
                app.settings.hide_factory = app.params.hide_factory;
                app.settings.hide_reserved = app.params.hide_reserved;
            }
            Tab::Scope => {
                self.plot_shown = true;
                app.scope.ui(ui, &mut app.shared, &app.params);
            }
            Tab::Alarms => {
                egui::CentralPanel::default().show(ui, |ui| app.alarms_tab(ui));
            }
        }
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tab.name()));
        response
            .clone()
            .on_hover_text("Drag to put it beside another view or into its own window");
    }

    fn is_closeable(&self, _: &Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _: &Tab) -> [bool; 2] {
        [false, false]
    }
}

impl App {
    pub(super) fn views(&mut self, ui: &mut egui::Ui) {
        let mut style = Style::from_egui(ui.style());
        style.tab_bar.height = 30.0;
        style.tab_bar.corner_radius = egui::CornerRadius::ZERO;
        style.tab_bar.bg_fill = ui.visuals().panel_fill;
        style.tab.tab_body.inner_margin = egui::Margin::ZERO;
        style.tab.tab_body.bg_fill = ui.visuals().panel_fill;
        // The views need all of the app, so the arrangement is taken out of it.
        let mut dock = std::mem::replace(&mut self.settings.layout, DockState::new(Vec::new()));
        let mut views = Views {
            app: self,
            plot_shown: false,
        };
        DockArea::new(&mut dock)
            .style(style)
            // Never over the top bar, where the options bring everything back.
            .window_bounds(ui.available_rect_before_wrap())
            .show_close_buttons(false)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_inside(ui, &mut views);
        let listed = views.plot_shown && self.shared.link == Link::Up;
        self.settings.layout = dock;
        self.scope.request_overview(listed, &self.shared);
    }
}
