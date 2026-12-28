#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod camera;
mod demo;
mod detect;
mod errand;
mod face;
mod filter;
mod lift;
mod light;
mod mcp;
mod mesh;
mod ml;
mod options;
mod record;
mod remote;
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
    let has = |name: &str| args.iter().any(|a| a == name);
    let start = app::Start {
        demo: has("--demo"),
        // Without a file there is nothing to show, but the webcam still stays off.
        picture: args.iter().position(|a| a == "--picture").map(|i| {
            let file = args.get(i + 1).map(String::as_str).unwrap_or_default();
            std::path::absolute(file).unwrap_or_default()
        }),
        blur: has("--blur"),
        hidden: has("--hidden"),
    };
    // An AI agent starts GlowCam like this, to talk to the one that is open.
    if args.first().is_some_and(|a| a == "mcp") {
        mcp::serve(&start, &args[1..]);
        return Ok(());
    }
    if !start.is_trial() && !tray::is_only_one(!start.hidden) {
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
