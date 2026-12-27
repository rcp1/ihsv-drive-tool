// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

// No console window on Windows. Debug builds keep it for error messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use ihsv_drive_tool::app::App;

fn main() -> eframe::Result {
    // Wayland ignores this icon, X11 and Windows show it.
    let icon = include_bytes!("../assets/ihsv-drive-tool.png");
    let icon = eframe::icon_data::from_png_bytes(icon).expect("valid icon");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("iHSV Drive Tool")
            .with_app_id("ihsv-drive-tool")
            .with_icon(icon)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ihsv-drive-tool",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
