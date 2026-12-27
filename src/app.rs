//! The window: live picture on the left, sliders on the right.

use crate::camera::{Camera, Command, Control, SMOOTH_EXPOSURE};
use crate::face::{Sighting, Steady};
use crate::filter::{Filter, Look};
use crate::demo;
use eframe::egui::{self, Color32, RichText, Slider};
use eframe::{egui_wgpu, wgpu};
use std::sync::atomic::Ordering;
use std::time::Instant;

pub struct App {
    render: egui_wgpu::RenderState,
    filter: Filter,
    picture: Option<egui::TextureId>,
    camera: Option<Camera>,
    demo_face: Option<Sighting>,
    steady: Steady,
    look: Look,
    last_seq: u64,
    last_frame: Instant,
    fps: f32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, demo_mode: bool) -> Self {
        let render = cc.wgpu_render_state.clone().expect("the wgpu renderer is always on");
        let mut app = Self {
            filter: Filter::new(&render.device),
            render,
            picture: None,
            camera: None,
            demo_face: None,
            steady: Steady::default(),
            look: Look::NATURAL,
            last_seq: 0,
            last_frame: Instant::now(),
            fps: 0.0,
        };
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        if demo_mode {
            app.demo_face = Some(demo::sighting());
            app.show(&demo::frame(1));
        } else {
            let ctx = cc.egui_ctx.clone();
            app.camera = Some(Camera::open(move || ctx.request_repaint()));
        }
        app
    }

    fn show(&mut self, frame: &crate::camera::Frame) {
        let (device, queue) = (&self.render.device, &self.render.queue);
        if self.filter.upload(device, queue, frame) {
            let (view, _) = self.filter.result().expect("just uploaded");
            let mut renderer = self.render.renderer.write();
            let smooth = wgpu::FilterMode::Linear;
            match self.picture {
                Some(id) => renderer.update_egui_texture_from_wgpu_texture(device, view, smooth, id),
                None => self.picture = Some(renderer.register_native_texture(device, view, smooth)),
            }
        }
    }

    fn update_picture(&mut self) {
        let mut seen = self.demo_face;
        if let Some(camera) = &self.camera {
            let frame = camera.shared.frame.lock().unwrap().clone();
            seen = *camera.shared.sighting.lock().unwrap();
            if let Some(frame) = frame.filter(|f| f.seq != self.last_seq) {
                self.last_seq = frame.seq;
                let dt = self.last_frame.elapsed().as_secs_f32().clamp(0.001, 0.5);
                self.last_frame = Instant::now();
                self.fps += (1.0 / dt - self.fps) * 0.05;
                self.show(&frame);
                self.steady.update(seen, dt);
            }
        }
        let (face, presence) =
            if self.demo_face.is_some() { (seen, 1.0) } else { (self.steady.face(), self.steady.presence) };
        self.filter.render(&self.render.device, &self.render.queue, &self.look, face, presence);
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.heading("GlowCam");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.look.on, "Filters on");
            });
        });
        ui.separator();

        ui.horizontal(|ui| {
            for (name, preset) in [("Natural", Look::NATURAL), ("Soft", Look::SOFT), ("Studio", Look::STUDIO)] {
                if ui.button(name).clicked() {
                    let l = self.look;
                    self.look = Look {
                        mirror: l.mirror,
                        split: l.split,
                        split_at: l.split_at,
                        show_mask: l.show_mask,
                        ..preset
                    };
                }
            }
        });
        ui.add_space(6.0);

        let look = &mut self.look;
        ui.add_enabled_ui(look.on, |ui| {
            section(ui, "Skin");
            amount(ui, "Smoothing", &mut look.smoothing, 0.0);
            amount(ui, "Keep texture", &mut look.texture, 0.0);
            section(ui, "Light and colour");
            amount(ui, "Face light", &mut look.light, 0.0);
            amount(ui, "Glow", &mut look.glow, 0.0);
            amount(ui, "Warmth", &mut look.warmth, -1.0);
            amount(ui, "Contrast", &mut look.contrast, 0.0);
        });

        section(ui, "View");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut look.mirror, "Mirror");
            ui.checkbox(&mut look.split, "Before / after");
            ui.checkbox(&mut look.show_mask, "Show skin mask");
        });
        if look.split {
            ui.add(Slider::new(&mut look.split_at, 0.02..=0.98).show_value(false).text("Divider"));
        }

        if let Some(camera) = &self.camera {
            let controls = camera.shared.controls.lock().unwrap().clone();
            if !controls.is_empty() {
                section(ui, "Camera");
                smooth_motion(ui, camera, &controls);
                for control in &controls {
                    camera_control(ui, camera, control);
                }
                if ui.button("Reset camera").clicked() {
                    let _ = camera.commands.send(Command::Reset);
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.update_picture();
        egui::Panel::right("controls").exact_size(310.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.sidebar(ui));
        });
        let back = egui::Frame::new().fill(Color32::from_gray(14)).inner_margin(12.0);
        egui::CentralPanel::default().frame(back).show(ui, |ui| {
            let status = match &self.camera {
                Some(c) => c.shared.status.lock().unwrap().clone(),
                None => String::new(),
            };
            let line = if self.camera.is_none() {
                "Demo picture".to_owned()
            } else if self.camera.as_ref().is_some_and(|c| c.shared.tracker_broken.load(Ordering::Relaxed)) {
                format!("{:.0} fps, face tracking is not working, so skin filters are off", self.fps)
            } else if self.steady.presence > 0.5 {
                format!("{:.0} fps, face found", self.fps)
            } else {
                format!("{:.0} fps, looking for a face", self.fps)
            };
            if let (Some(id), Some((_, (w, h))), true) = (self.picture, self.filter.result(), status.is_empty()) {
                let room = ui.available_size() - egui::vec2(0.0, 26.0);
                let scale = (room.x / w as f32).min(room.y / h as f32);
                let size = egui::vec2(w as f32, h as f32) * scale;
                ui.vertical_centered(|ui| {
                    ui.add_space((room.y - size.y) * 0.5);
                    ui.add(egui::Image::new((id, size)).corner_radius(8.0));
                    ui.add_space(4.0);
                    ui.label(RichText::new(line).color(Color32::from_gray(150)));
                });
            } else {
                ui.centered_and_justified(|ui| ui.label(RichText::new(status).size(18.0)));
            }
        });
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).strong());
}

fn amount(ui: &mut egui::Ui, label: &str, value: &mut f32, min: f32) {
    let percent = Slider::new(value, min..=1.0)
        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
        .custom_parser(|s| s.trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0));
    ui.add(percent.text(label));
}

/// Auto exposure slows the camera right down in a dim room. This trades some light for 30 fps.
fn smooth_motion(ui: &mut egui::Ui, camera: &Camera, controls: &[Control]) {
    let Some(exposure) = controls.iter().find(|c| c.name == "Exposure" && c.auto.is_some()) else {
        return;
    };
    let mut on = exposure.auto == Some(false) && exposure.value <= SMOOTH_EXPOSURE;
    let hint = "Keeps the picture at full speed in a dim room. It will look darker.";
    if ui.checkbox(&mut on, "Smooth motion").on_hover_text(hint).changed() {
        let _ = camera.commands.send(if on {
            Command::Value("Exposure", SMOOTH_EXPOSURE.clamp(exposure.min, exposure.max))
        } else {
            Command::Auto("Exposure", true)
        });
    }
}

fn camera_control(ui: &mut egui::Ui, camera: &Camera, control: &Control) {
    let mut value = control.value;
    ui.horizontal(|ui| {
        let slider = Slider::new(&mut value, control.min..=control.max).step_by(control.step).text(control.name);
        if ui.add(slider).changed() {
            // Shown straight away; the camera thread reads back what the camera accepted.
            for c in camera.shared.controls.lock().unwrap().iter_mut().filter(|c| c.name == control.name) {
                c.value = value;
            }
            let _ = camera.commands.send(Command::Value(control.name, value));
        }
        if let Some(mut auto) = control.auto {
            if ui.checkbox(&mut auto, "Auto").changed() {
                let _ = camera.commands.send(Command::Auto(control.name, auto));
            }
        }
    });
}
