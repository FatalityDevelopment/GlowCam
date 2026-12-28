#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod camera;
mod demo;
mod detect;
mod face;
mod filter;
mod segment;
mod selftest;

use eframe::{egui, egui_wgpu, wgpu};

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--selftest") {
        selftest::run(args.iter().any(|a| a == "--quick"));
        return Ok(());
    }
    let demo = args.iter().any(|a| a == "--demo");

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
    eframe::run_native("GlowCam", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, demo)))))
}
