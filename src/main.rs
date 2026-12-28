#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod camera;
mod demo;
mod detect;
mod face;
mod filter;
mod lift;
mod light;
mod mesh;
mod ml;
mod record;
mod segment;
mod selftest;
mod settings;
mod sidebar;
mod sound;
mod studio;
mod tray;
mod vcam;

use eframe::{egui, egui_wgpu, wgpu};

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--selftest") {
        selftest::run(args.iter().any(|a| a == "--quick"));
        return Ok(());
    }
    // GlowCam starts itself with these, after Windows has asked for permission.
    for (name, job) in [("--install-camera", vcam::install as fn() -> _), ("--remove-camera", vcam::remove)] {
        if args.iter().any(|a| a == name) {
            std::process::exit(if job().is_ok() { 0 } else { 1 });
        }
    }
    let demo = args.iter().any(|a| a == "--demo");
    let start = app::Start {
        demo,
        blur: args.iter().any(|a| a == "--blur"),
        hidden: args.iter().any(|a| a == "--hidden"),
    };
    if !demo && !tray::is_only_one(!start.hidden) {
        return Ok(());
    }

    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("GlowCam")
            .with_icon(tray::window_icon())
            .with_inner_size([1240.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    if start.hidden {
        // The window library shows every window once. Off the screen, nobody sees that.
        options.viewport = options.viewport.with_position([-20000.0, -20000.0]);
    }
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.power_preference = wgpu::PowerPreference::HighPerformance;
    }
    eframe::run_native("GlowCam", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, start)))))
}
