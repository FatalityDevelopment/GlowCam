//! The window's lifecycle: the camera, the picture, and what is remembered between runs.

use crate::camera::{Camera, Command};
use crate::demo;
use crate::face::{Sighting, Steady};
use crate::filter::{Back, Filter, Look, Scene};
use crate::light::{Framing, Light};
use crate::settings::{self, Kept, Preset, Settings};
use crate::tray::{self, Tray, Wish};
use crate::vcam::{Setup, VirtualCamera};
use eframe::egui::{self, Color32, RichText};
use eframe::{egui_wgpu, wgpu};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// How GlowCam was started.
#[derive(Clone, Copy, Default)]
pub struct Start {
    pub demo: bool,
    pub blur: bool,
    /// Straight to the icon beside the clock.
    pub hidden: bool,
}

pub const BUILT_IN: [(&str, Look); 4] = [
    ("Natural", Look::NATURAL),
    ("Soft", Look::SOFT),
    ("Studio", Look::STUDIO),
    ("Glam", Look::GLAM),
];

pub struct App {
    ctx: egui::Context,
    render: egui_wgpu::RenderState,
    filter: Filter,
    picture: Option<egui::TextureId>,
    pub camera: Option<Camera>,
    demo_face: Option<Sighting>,
    steady: Steady,
    pub look: Look,
    last_seq: u64,
    last_frame: Instant,
    drawn: Look,
    redraw: bool,
    fps: f32,
    /// What the room's light needs, and what is applied while easing towards it.
    light_goal: Light,
    light: Light,
    framing: Framing,
    measured: Instant,
    pub backdrop_problem: String,
    pub virtual_camera: VirtualCamera,

    pub settings: Settings,
    saved: Settings,
    file: Option<PathBuf>,
    changed: Instant,
    pub save_problem: String,
    pub starts_with_windows: bool,
    /// The name being typed for a new look.
    pub naming: Option<String>,
    /// The look about to be deleted, if the person says so.
    pub deleting: Option<usize>,

    tray: Option<Tray>,
    /// What the keys were last set up for: on or off, and how many looks.
    keys_for: Option<(bool, usize)>,
    pub keys_taken: bool,
    /// The window is closed and only the icon beside the clock is left.
    hidden: bool,
    starts: Start,
    needed: Instant,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Start) -> Self {
        let render = cc.wgpu_render_state.clone().expect("the wgpu renderer is always on");
        // The demo is for trying things, so it neither reads nor changes what is remembered.
        let file = if start.demo { None } else { settings::file() };
        let settings = file.as_deref().map(Settings::load).unwrap_or_default();
        let mut look = settings.look;
        if start.blur {
            look.back = Back::Blur;
        }
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            filter: Filter::new(&render.device),
            render,
            picture: None,
            camera: None,
            demo_face: None,
            steady: Steady::default(),
            look,
            last_seq: 0,
            last_frame: Instant::now(),
            drawn: look,
            redraw: true,
            fps: 0.0,
            light_goal: Light::default(),
            light: Light::default(),
            framing: Framing::default(),
            measured: Instant::now() - Duration::from_secs(1),
            backdrop_problem: String::new(),
            virtual_camera: VirtualCamera::new(),
            saved: settings.clone(),
            settings,
            file,
            changed: Instant::now(),
            save_problem: String::new(),
            starts_with_windows: settings::starts_with_windows(),
            naming: None,
            deleting: None,
            tray: None,
            keys_for: None,
            keys_taken: false,
            hidden: start.hidden,
            starts: start,
            needed: Instant::now(),
        };
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        if let Some(path) = app.settings.backdrop.clone() {
            app.load_backdrop(&path);
        }
        if start.demo {
            app.demo_face = Some(demo::mapped());
            app.show(&demo::frame(1));
            app.filter.set_person(&app.render.device, &app.render.queue, &demo::person());
        } else {
            let ready = app.virtual_camera.setup == Setup::Ready;
            app.virtual_camera.switch(ready && app.settings.virtual_camera);
            let ctx = cc.egui_ctx.clone();
            tray::when_started_again(move || {
                tray::SHOW.store(true, Ordering::Relaxed);
                ctx.request_repaint();
            });
        }
        app
    }

    pub fn is_demo(&self) -> bool {
        self.starts.demo
    }

    /// Starts the chosen camera, closing the one in use first.
    pub fn open_camera(&mut self) {
        self.camera = None;
        self.last_seq = 0;
        self.steady = Steady::default();
        self.filter.forget_person(&self.render.device, &self.render.queue);
        let ctx = self.ctx.clone();
        let (wanted, kept) = (self.settings.camera.clone(), self.settings.controls.clone());
        self.camera = Some(Camera::open(wanted, kept, move || ctx.request_repaint()));
    }

    /// Changes a camera control and remembers it for that camera.
    pub fn control(&mut self, command: Command) {
        let Some(camera) = &self.camera else { return };
        let kept = self.settings.controls.entry(camera.shared.using.lock().unwrap().clone()).or_default();
        match command {
            Command::Value(name, value) => drop(kept.insert(name.into(), Kept::Value(value))),
            Command::Auto(name, true) => drop(kept.insert(name.into(), Kept::Auto)),
            Command::Auto(name, false) => {
                let controls = camera.shared.controls.lock().unwrap();
                if let Some(c) = controls.iter().find(|c| c.name == name) {
                    kept.insert(name.into(), Kept::Value(c.value));
                }
            }
            Command::Reset => kept.clear(),
        }
        let _ = camera.commands.send(command);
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
            let wanted = self.look.needs_person();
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
            let exact = self.look.is_exact();
            camera.shared.want_exact.store(exact, Ordering::Relaxed);
            if exact && !wanted {
                let checked = camera.shared.checked.lock().unwrap().clone();
                frame = checked.or(frame);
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
                // The light in a room changes slowly, so looking a few times a second is plenty.
                if self.measured.elapsed() > Duration::from_millis(250) {
                    self.measured = Instant::now();
                    self.light_goal = Light::measure(&frame);
                }
                let first = self.light == Light::default();
                let t = if first { 1.0 } else { 1.0 - (-dt / 1.2).exp() };
                self.light = self.light.towards(self.light_goal, t);
                self.framing.follow(seen.map(|s| s.face), self.look.framing, self.look.framing_close, dt);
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
        let scene = Scene { face, presence, light: self.light, view: self.framing.view() };
        self.filter.render(device, queue, &self.look, &scene, viewer.is_some());
        if let Some(viewer) = viewer {
            self.filter.sent(device, |picture| viewer.write(picture));
        }
    }

    /// Loads a picture and crops it to the camera's shape.
    pub fn load_backdrop(&mut self, path: &Path) -> bool {
        let (w, h) = self.filter.result().map_or((1280, 720), |(_, size)| size);
        let (device, queue) = (&self.render.device, &self.render.queue);
        self.redraw = true;
        match image::open(path) {
            Ok(picture) => {
                let fitted = picture.resize_to_fill(w, h, image::imageops::FilterType::Triangle).into_rgba8();
                self.filter.set_backdrop(device, queue, w, h, &fitted);
                self.settings.backdrop = Some(path.into());
                self.backdrop_problem.clear();
                true
            }
            Err(_) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.backdrop_problem = format!("{name} could not be opened. Choose a JPG or PNG picture.");
                false
            }
        }
    }

    pub fn use_preset(&mut self, index: usize) {
        if let Some((_, preset)) = BUILT_IN.get(index) {
            self.look = self.look.restyled(*preset);
        } else if let Some(preset) = self.settings.presets.get(index - BUILT_IN.len()).cloned() {
            self.look = self.look.switched(preset.look);
            if let Some(path) = preset.backdrop.filter(|p| self.settings.backdrop.as_ref() != Some(p)) {
                self.load_backdrop(&path);
            }
        }
    }

    pub fn keep_preset(&mut self, name: String) {
        let backdrop = self.settings.backdrop.clone().filter(|_| self.look.back == Back::Picture);
        self.settings.keep(Preset { name, look: self.look, backdrop });
    }

    fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Visible(!hidden));
        if !hidden {
            if std::mem::take(&mut self.starts.hidden) {
                self.ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(120.0, 80.0)));
            }
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    /// The icon beside the clock, the keys, and closing the window.
    fn answer(&mut self) {
        if self.starts.demo {
            return;
        }
        if self.tray.is_none() {
            self.tray = Some(Tray::new(&self.ctx));
            if self.hidden {
                let there = self.tray.as_ref().is_some_and(Tray::is_there);
                self.set_hidden(there);
            }
        }
        let wishes: Vec<Wish> = self.tray.as_ref().map(|t| t.wishes.try_iter().collect()).unwrap_or_default();
        for wish in wishes {
            match wish {
                Wish::Show => self.set_hidden(false),
                Wish::Filters => self.look.on = !self.look.on,
                Wish::Blur => {
                    self.look.back = if self.look.back == Back::Blur { Back::Real } else { Back::Blur };
                }
                Wish::Preset(i) => self.use_preset(i),
                Wish::Quit => {
                    self.settings.stay = false;
                    self.saved.stay = false;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if tray::SHOW.swap(false, Ordering::Relaxed) {
            self.set_hidden(false);
        }
        let Some(tray) = &mut self.tray else { return };
        tray.tick_boxes(self.look.on, self.look.back == Back::Blur);
        let keys = (self.settings.hotkeys, BUILT_IN.len() + self.settings.presets.len());
        if self.keys_for != Some(keys) {
            self.keys_for = Some(keys);
            self.keys_taken = !tray.listen(keys.0, keys.1);
        }
        let closing = self.ctx.input(|i| i.viewport().close_requested());
        if closing && self.settings.stay && tray.is_there() {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.set_hidden(true);
        }
    }

    /// While GlowCam is only an icon and no app is watching, the webcam and its light are off.
    fn mind_the_camera(&mut self) {
        if self.starts.demo {
            return;
        }
        if !self.hidden || self.virtual_camera.viewer().is_some() {
            self.needed = Instant::now();
            if self.camera.is_none() {
                self.open_camera();
            }
        } else if self.needed.elapsed() > Duration::from_secs(3) || self.starts.hidden {
            self.camera = None;
        }
        if self.hidden {
            self.ctx.request_repaint_after(Duration::from_millis(350));
        }
    }

    /// Saves a second after the last change, so dragging a slider does not write a hundred files.
    fn remember(&mut self, now: bool) {
        self.settings.look = self.look;
        if self.settings == self.saved {
            self.changed = Instant::now();
            return;
        }
        if !now && self.changed.elapsed() < Duration::from_secs(1) {
            self.ctx.request_repaint_after(Duration::from_millis(1050));
            return;
        }
        self.saved = self.settings.clone();
        if let Some(file) = &self.file {
            self.save_problem = match self.settings.save(file) {
                Ok(()) => String::new(),
                Err(e) => format!("Your settings could not be saved: {e}"),
            };
        }
    }
}

impl eframe::App for App {
    /// Also runs while the window is minimised, so a call does not freeze when GlowCam is hidden.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.answer();
        self.virtual_camera.tick();
        self.mind_the_camera();
        self.update_picture();
        self.remember(false);
        if self.demo_face.is_some() {
            let wait = if self.virtual_camera.viewer().is_some() { 33 } else { 400 };
            self.ctx.request_repaint_after(Duration::from_millis(wait));
        }
    }

    fn on_exit(&mut self) {
        self.remember(true);
        self.camera = None;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::right("controls").exact_size(310.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.sidebar(ui));
        });
        let back = egui::Frame::new().fill(Color32::from_gray(14)).inner_margin(12.0);
        egui::CentralPanel::default().frame(back).show(ui, |ui| {
            let status = match &self.camera {
                Some(c) => c.shared.status.lock().unwrap().clone(),
                None if self.is_demo() => String::new(),
                None => "Starting the camera…".to_owned(),
            };
            let line = if self.is_demo() {
                "Demo picture".to_owned()
            } else if self.camera.as_ref().is_some_and(|c| c.shared.tracker_broken.load(Ordering::Relaxed)) {
                format!("{:.0} fps, face tracking is not working, so skin filters are off", self.fps)
            } else if self.look.back != Back::Real
                && self.camera.as_ref().is_some_and(|c| c.shared.cutout_broken.load(Ordering::Relaxed))
            {
                format!("{:.0} fps, the background filter is not working, so everything is blurred or covered", self.fps)
            } else if self.look.needs_person()
                && self.camera.as_ref().is_some_and(|c| c.shared.cutout_broken.load(Ordering::Relaxed))
            {
                format!("{:.0} fps, finding your outline is not working, so the tan is off", self.fps)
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
                let mut again = false;
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.42);
                    ui.label(RichText::new(&status).size(18.0));
                    ui.add_space(10.0);
                    if !status.starts_with("Starting") {
                        again = ui.button("Try again").clicked();
                    }
                });
                if again {
                    self.open_camera();
                }
            }
        });
    }
}
