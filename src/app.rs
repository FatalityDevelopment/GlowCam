//! The window: live picture on the left, sliders on the right.

use crate::camera::{Camera, Command, Control, SMOOTH_EXPOSURE};
use crate::face::{Sighting, Steady};
use crate::filter::{Back, Filter, Look};
use crate::demo;
use crate::vcam::{Setup, VirtualCamera};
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
    drawn: Look,
    redraw: bool,
    fps: f32,
    backdrop: Backdrop,
    virtual_camera: VirtualCamera,
}

/// The picture shown behind you.
#[derive(Default)]
struct Backdrop {
    name: String,
    problem: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, demo_mode: bool, blur: bool) -> Self {
        let render = cc.wgpu_render_state.clone().expect("the wgpu renderer is always on");
        let mut app = Self {
            filter: Filter::new(&render.device),
            render,
            picture: None,
            camera: None,
            demo_face: None,
            steady: Steady::default(),
            look: Look { back: if blur { Back::Blur } else { Back::Real }, ..Look::NATURAL },
            last_seq: 0,
            last_frame: Instant::now(),
            drawn: Look::NATURAL,
            redraw: true,
            fps: 0.0,
            backdrop: Backdrop::default(),
            virtual_camera: VirtualCamera::new(),
        };
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        if demo_mode {
            app.demo_face = Some(demo::sighting());
            app.show(&demo::frame(1));
            app.filter.set_person(&app.render.device, &app.render.queue, &demo::person());
        } else {
            let ctx = cc.egui_ctx.clone();
            app.camera = Some(Camera::open(move || ctx.request_repaint()));
            app.virtual_camera.switch(app.virtual_camera.setup == Setup::Ready);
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
        let mut fresh = self.demo_face.is_some() && self.last_frame.elapsed().as_millis() > 30;
        if fresh {
            self.last_frame = Instant::now();
        }
        if let Some(camera) = &self.camera {
            let mut frame = camera.shared.frame.lock().unwrap().clone();
            let wanted = self.look.back != Back::Real;
            camera.shared.want_cutout.store(wanted, Ordering::Relaxed);
            let cutout = if wanted { camera.shared.cutout.lock().unwrap().clone() } else { None };
            if let Some(cutout) = cutout {
                if cutout.frame.seq != self.last_seq {
                    self.filter.set_person(&self.render.device, &self.render.queue, &cutout.mask);
                }
                frame = Some(cutout.frame);
            } else {
                self.filter.forget_person(&self.render.device, &self.render.queue);
            }
            seen = *camera.shared.sighting.lock().unwrap();
            if let Some(frame) = frame.filter(|f| f.seq != self.last_seq) {
                fresh = true;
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
        let viewer = self.virtual_camera.viewer().filter(|_| fresh);
        // The window is also redrawn for things like the pointer moving. The picture stays then.
        if !fresh && !self.redraw && self.drawn == self.look {
            return;
        }
        (self.drawn, self.redraw) = (self.look, false);
        let (device, queue) = (&self.render.device, &self.render.queue);
        self.filter.render(device, queue, &self.look, face, presence, viewer.is_some());
        if let Some(viewer) = viewer {
            self.filter.sent(device, |picture| viewer.write(picture));
        }
    }

    fn other_apps(&mut self, ui: &mut egui::Ui) {
        section(ui, "Use in Zoom and Discord");
        let camera = &mut self.virtual_camera;
        if camera.is_asking() {
            ui.label("Waiting for Windows…");
        } else if camera.setup == Setup::Ready {
            let mut on = camera.is_on();
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, "Virtual camera").changed() {
                    camera.switch(on);
                }
                let hint = "Takes GlowCam off Windows' list of cameras. You can set it up again later.";
                if ui.small_button("Remove").on_hover_text(hint).clicked() {
                    let ctx = ui.ctx().clone();
                    camera.ask_admin("--remove-camera", move || ctx.request_repaint());
                }
            });
            if on && camera.problem.lock().unwrap().is_empty() {
                let in_use = camera.viewer().is_some();
                ui.weak(if in_use { "An app is using it now." } else { "Pick GlowCam as the camera in your app." });
            }
        } else {
            let (label, hint) = if camera.setup == Setup::Old {
                ("Update virtual camera", "The camera was set up by another version of GlowCam.")
            } else {
                ("Set up virtual camera", "Adds GlowCam to Windows' list of cameras.")
            };
            if ui.button(label).on_hover_text(hint).clicked() {
                let ctx = ui.ctx().clone();
                camera.ask_admin("--install-camera", move || ctx.request_repaint());
            }
            ui.weak("Windows will ask for permission once.");
        }
        let problem = camera.problem.lock().unwrap();
        if !problem.is_empty() {
            ui.colored_label(Color32::from_rgb(240, 140, 120), problem.as_str());
        }
    }

    /// Loads a picture and crops it to the camera's shape.
    fn load_backdrop(&mut self, path: &std::path::Path) {
        let (w, h) = self.filter.result().map_or((1280, 720), |(_, size)| size);
        match image::open(path) {
            Ok(picture) => {
                let fitted = picture.resize_to_fill(w, h, image::imageops::FilterType::Triangle).into_rgba8();
                self.filter.set_backdrop(&self.render.device, &self.render.queue, w, h, &fitted);
                self.backdrop.name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.backdrop.problem.clear();
                self.look.back = Back::Picture;
                self.redraw = true;
            }
            Err(_) => self.backdrop.problem = "That file could not be opened. Use a JPG or PNG picture.".into(),
        }
    }

    fn background(&mut self, ui: &mut egui::Ui) {
        section(ui, "Background");
        let mut choose = false;
        ui.horizontal(|ui| {
            for (name, back) in
                [("Real", Back::Real), ("Blur", Back::Blur), ("Colour", Back::Colour), ("Picture", Back::Picture)]
            {
                if ui.selectable_label(self.look.back == back, name).clicked() {
                    choose = back == Back::Picture && self.backdrop.name.is_empty();
                    if !choose {
                        self.look.back = back;
                    }
                }
            }
        });
        match self.look.back {
            Back::Blur => amount(ui, "Blur", &mut self.look.back_blur, 0.0),
            Back::Colour => {
                ui.color_edit_button_rgb(&mut self.look.back_colour);
            }
            Back::Picture => {
                ui.horizontal(|ui| {
                    choose |= ui.button("Choose picture").clicked();
                    ui.add(egui::Label::new(&self.backdrop.name).truncate());
                });
            }
            Back::Real => {}
        }
        if !self.backdrop.problem.is_empty() {
            ui.colored_label(Color32::from_rgb(240, 140, 120), &self.backdrop.problem);
        }
        if choose {
            if let Some(path) = rfd::FileDialog::new().add_filter("Pictures", &["jpg", "jpeg", "png"]).pick_file() {
                self.load_backdrop(&path);
            }
        }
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
                    self.look = self.look.restyled(preset);
                }
            }
        });
        ui.add_space(6.0);

        let look = &mut self.look;
        ui.add_enabled_ui(look.on, |ui| {
            section(ui, "Skin");
            amount(ui, "Smoothing", &mut look.smoothing, 0.0);
            amount(ui, "Keep texture", &mut look.texture, 0.0);
            amount(ui, "Remove spots", &mut look.spots, 0.0);
            section(ui, "Eyes and teeth");
            amount(ui, "Brighten eyes", &mut look.eyes, 0.0);
            amount(ui, "Whiten teeth", &mut look.teeth, 0.0);
            section(ui, "Light and colour");
            amount(ui, "Face light", &mut look.light, 0.0);
            amount(ui, "Glow", &mut look.glow, 0.0);
            amount(ui, "Warmth", &mut look.warmth, -1.0);
            amount(ui, "Contrast", &mut look.contrast, 0.0);
        });

        self.background(ui);
        self.other_apps(ui);

        let look = &mut self.look;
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
    /// Also runs while the window is minimised, so a call does not freeze when GlowCam is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.virtual_camera.tick();
        self.update_picture();
        if self.demo_face.is_some() {
            let wait = if self.virtual_camera.viewer().is_some() { 33 } else { 400 };
            ctx.request_repaint_after(std::time::Duration::from_millis(wait));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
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
            } else if self.look.back != Back::Real
                && self.camera.as_ref().is_some_and(|c| c.shared.cutout_broken.load(Ordering::Relaxed))
            {
                format!("{:.0} fps, the background filter is not working, so everything is blurred or covered", self.fps)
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
