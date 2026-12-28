#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod camera;
mod demo;
mod detect;
mod face;
mod filter;
mod ml;
mod segment;
mod selftest;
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
    let blur = args.iter().any(|a| a == "--blur");

    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("GlowCam")
            .with_inner_size([1240.0, 720.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    if let egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.power_preference = wgpu::PowerPreference::HighPerformance;
    }
    eframe::run_native("GlowCam", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, demo, blur)))))
}
