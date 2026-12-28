//! The window's lifecycle: the camera, photos and recordings, and what is remembered between runs.

use crate::camera::{Camera, Command};
use crate::errand::Errand;
use crate::filter::{Back, Look};
use crate::mcp;
use crate::record;
use crate::remote::Call;
use crate::settings::{self, Kept, Preset, Settings};
use crate::studio::{Ask, State, Studio};
use crate::tray::{self, Tray, Wish};
use crate::vcam::{Setup, VirtualCamera};
use eframe::egui::{self, Color32, RichText};
use eframe::{egui_wgpu, wgpu};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// How GlowCam was started.
#[derive(Clone, Default)]
pub struct Start {
    /// A drawn face that keeps still.
    pub demo: bool,
    /// A picture file in place of the webcam.
    pub picture: Option<PathBuf>,
    pub blur: bool,
    /// Straight to the icon beside the clock.
    pub hidden: bool,
}

impl Start {
    pub fn is_trial(&self) -> bool {
        self.demo || self.picture.is_some()
    }
}

pub const BUILT_IN: [(&str, Look); 4] =
    [("Natural", Look::NATURAL), ("Soft", Look::SOFT), ("Studio", Look::STUDIO), ("Glam", Look::GLAM)];

/// How long the name of a look may be.
pub const LONGEST_NAME: usize = 24;

/// Whether the person's own look may have this name.
pub fn can_be_called(name: &str) -> bool {
    let taken = BUILT_IN.iter().any(|(built_in, _)| built_in.eq_ignore_ascii_case(name));
    !name.trim().is_empty() && name.chars().count() <= LONGEST_NAME && !taken
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Tab {
    #[default]
    Look,
    Record,
    Camera,
}

pub struct App {
    pub ctx: egui::Context,
    render: egui_wgpu::RenderState,
    pub studio: Studio,
    picture: Option<egui::TextureId>,
    /// Which of the studio's textures that is.
    texture: u64,
    pub state: State,
    pub tab: Tab,
    pub microphones: Vec<(String, String)>,
    /// When to take the photo that was asked for.
    pub photo_due: Option<Instant>,
    /// When the camera was opened. A photo waits for it to get used to the light.
    opened: Instant,
    pub camera: Option<Camera>,
    pub look: Look,
    /// The look the studio has.
    drawn: Look,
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
    /// Quit was chosen, so the window really closes.
    quitting: bool,
    /// The window is closed and only the icon beside the clock is left.
    hidden: bool,
    starts: Start,
    needed: Instant,
    /// What AI agents ask for.
    pub calls: Option<Receiver<Call>>,
    /// Those that wait for a photo or a recording, and since when.
    pub errands: Vec<(Call, Errand, Instant)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Start) -> Self {
        let render = cc.wgpu_render_state.clone().expect("the wgpu renderer is always on");
        // For trying things, so it neither reads nor changes what is remembered.
        let file = if start.is_trial() { None } else { settings::file() };
        let mut settings = file.as_deref().map(Settings::load).unwrap_or_default();
        // Other apps only get a demo when someone asks for it.
        settings.virtual_camera &= !start.is_trial();
        let mut look = settings.look;
        if start.blur {
            look.back = Back::Blur;
        }
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            studio: Studio::open(render.device.clone(), render.queue.clone(), look, start.demo, cc.egui_ctx.clone()),
            render,
            picture: None,
            texture: 0,
            state: State::default(),
            tab: Tab::default(),
            microphones: Vec::new(),
            photo_due: None,
            opened: Instant::now(),
            camera: None,
            look,
            drawn: look,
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
            quitting: false,
            hidden: start.hidden,
            starts: start,
            needed: Instant::now(),
            calls: None,
            errands: Vec::new(),
        };
        app.listen();
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        if let Some(path) = app.settings.backdrop.clone() {
            app.load_backdrop(&path);
        }
        if !app.is_trial() {
            if app.virtual_camera.setup == Setup::Ready {
                app.virtual_camera.switch(app.copies());
            }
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

    /// Whether this is a demo or a picture, so nothing is remembered and the webcam stays off.
    pub fn is_trial(&self) -> bool {
        self.starts.is_trial()
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Starts the chosen camera, closing the one in use first.
    pub fn open_camera(&mut self) {
        self.close_camera();
        let (ctx, bell) = (self.ctx.clone(), self.studio.bell());
        let (wanted, kept) = (self.settings.camera.clone(), self.settings.controls.clone());
        let camera = match self.starts.picture.clone() {
            Some(path) => Camera::picture(path, wanted.as_deref(), bell),
            None => Camera::open(wanted, kept, bell),
        };
        self.studio.ask(Ask::Camera(Some(camera.shared.clone())));
        self.camera = Some(camera);
        self.opened = Instant::now();
        ctx.request_repaint_after(Duration::from_millis(300));
    }

    fn close_camera(&mut self) {
        if self.camera.take().is_some() {
            self.studio.ask(Ask::Camera(None));
        }
    }

    /// How many virtual cameras there should be.
    pub fn copies(&self) -> usize {
        if self.settings.virtual_camera { self.settings.copies.max(1) } else { 0 }
    }

    pub fn folder(&self) -> PathBuf {
        self.settings.folder.clone().unwrap_or_else(record::usual_folder)
    }

    /// The recording that is going on, or being finished.
    pub fn recording(&self) -> Option<&record::Progress> {
        self.state.recording.as_deref().filter(|r| r.end.lock().unwrap().is_none())
    }

    pub fn take_photo(&mut self) {
        let wait = if self.settings.photo_timer { 3 } else { 0 };
        self.photo_due = Some(Instant::now() + Duration::from_secs(wait));
    }

    pub fn give_up_photo(&mut self) {
        self.photo_due = None;
        self.studio.ask(Ask::Photo(None));
    }

    pub fn start_or_stop(&mut self) {
        if self.recording().is_some() {
            self.studio.ask(Ask::StopRecording);
        } else {
            self.studio.ask(Ask::Record(record::new_file(&self.folder(), "mp4"), self.settings.mic.clone()));
        }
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
        // Shown straight away; the camera thread reads back what the camera accepted.
        for c in camera.shared.controls.lock().unwrap().iter_mut() {
            match command {
                Command::Value(name, value) if c.name == name => (c.value, c.auto) = (value, c.auto.map(|_| false)),
                Command::Auto(name, on) if c.name == name => c.auto = c.auto.map(|_| on),
                _ => {}
            }
        }
        let _ = camera.commands.send(command);
    }

    /// Tells the studio what is wanted and picks up what it has made.
    fn update_picture(&mut self) {
        self.studio.board.window.store(!self.hidden, Ordering::Relaxed);
        if self.drawn != self.look {
            self.drawn = self.look;
            self.studio.ask(Ask::Style(self.look));
        }
        self.state = self.studio.board.state.lock().unwrap().clone();
        if let Some((view, _, number)) = &*self.studio.board.picture.lock().unwrap()
            && *number != self.texture
        {
            self.texture = *number;
            let mut renderer = self.render.renderer.write();
            let (device, smooth) = (&self.render.device, wgpu::FilterMode::Linear);
            match self.picture {
                Some(id) => renderer.update_egui_texture_from_wgpu_texture(device, view, smooth, id),
                None => self.picture = Some(renderer.register_native_texture(device, view, smooth)),
            }
        }
        if let Some(due) = self.photo_due {
            // A webcam's first pictures are dark, and the face has not been found yet.
            let due = if self.is_demo() { due } else { due.max(self.opened + Duration::from_millis(1500)) };
            match due.checked_duration_since(Instant::now()) {
                Some(left) => self.ctx.request_repaint_after(left.min(Duration::from_millis(100))),
                None => {
                    self.photo_due = None;
                    self.studio.ask(Ask::Photo(Some(record::new_file(&self.folder(), "jpg"))));
                }
            }
        }
        if self.recording().is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn picture_size(&self) -> Option<(u32, u32)> {
        self.studio.board.picture.lock().unwrap().as_ref().map(|(_, size, _)| *size)
    }

    /// Loads a picture and crops it to the camera's shape.
    pub fn load_backdrop(&mut self, path: &Path) -> bool {
        let (w, h) = self.picture_size().unwrap_or((1280, 720));
        match image::open(path) {
            Ok(picture) => {
                let fitted = picture.resize_to_fill(w, h, image::imageops::FilterType::Triangle).into_rgba8();
                self.studio.ask(Ask::Backdrop(w, h, fitted.into_raw()));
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

    /// Whether the picture has this look now, untouched.
    pub fn wears(&self, index: usize) -> bool {
        let look = match index.checked_sub(BUILT_IN.len()) {
            Some(own) => self.look.switched(self.settings.presets[own].look),
            None => self.look.restyled(BUILT_IN[index].1),
        };
        self.look == look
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
        if self.is_trial() {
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
                Wish::Photo => self.take_photo(),
                Wish::Record => self.start_or_stop(),
                Wish::Preset(i) => self.use_preset(i),
                Wish::Quit => {
                    self.quitting = true;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if tray::SHOW.swap(false, Ordering::Relaxed) {
            self.set_hidden(false);
        }
        let recording = self.recording().is_some();
        let Some(tray) = &mut self.tray else { return };
        tray.show_recording(recording);
        tray.tick_boxes(self.look.on, self.look.back == Back::Blur);
        let keys = (self.settings.hotkeys, BUILT_IN.len() + self.settings.presets.len());
        if self.keys_for != Some(keys) {
            self.keys_for = Some(keys);
            self.keys_taken = !tray.listen(keys.0, keys.1);
        }
        let closing = self.ctx.input(|i| i.viewport().close_requested());
        // A recording goes on beside the clock, where the red icon and its menu can stop it.
        let quitting = std::mem::take(&mut self.quitting);
        if closing && !quitting && (self.settings.stay || recording) && tray.is_there() {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.set_hidden(true);
        }
    }

    /// While GlowCam is only an icon and nothing needs the picture, the webcam and its light are off.
    fn mind_the_camera(&mut self) {
        if self.is_trial() {
            if self.starts.picture.is_some() && self.camera.is_none() {
                self.open_camera();
            }
            return;
        }
        let busy = self.photo_due.is_some() || self.recording().is_some() || !self.errands.is_empty();
        if !self.hidden || busy || self.virtual_camera.is_watched() {
            self.needed = Instant::now();
            if self.camera.is_none() {
                self.open_camera();
            }
        } else if self.needed.elapsed() > Duration::from_secs(3) || self.starts.hidden {
            self.close_camera();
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
    /// Also runs while the window is hidden or Windows is locked, only less often. The picture has
    /// its own thread, so it does not slow down.
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.answer();
        self.answer_calls();
        self.mind_errands();
        self.virtual_camera.tick(self.copies());
        self.mind_the_camera();
        self.update_picture();
        self.remember(false);
    }

    fn on_exit(&mut self) {
        mcp::forget(self.is_trial());
        self.remember(true);
        self.close_camera();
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
                format!("{:.0} fps, face tracking is not working, so skin filters are off", self.state.fps)
            } else if self.look.back != Back::Real
                && self.camera.as_ref().is_some_and(|c| c.shared.cutout_broken.load(Ordering::Relaxed))
            {
                format!(
                    "{:.0} fps, the background filter is not working, so everything is blurred or covered",
                    self.state.fps
                )
            } else if self.look.needs().outline
                && self.camera.as_ref().is_some_and(|c| c.shared.cutout_broken.load(Ordering::Relaxed))
            {
                format!("{:.0} fps, finding your outline is not working, so the tan is off", self.state.fps)
            } else if self.state.presence > 0.5 {
                format!("{:.0} fps, face found", self.state.fps)
            } else {
                format!("{:.0} fps, looking for a face", self.state.fps)
            };
            if let (Some(id), Some((w, h)), true) = (self.picture, self.picture_size(), status.is_empty()) {
                let room = ui.available_size() - egui::vec2(0.0, 26.0);
                let scale = (room.x / w as f32).min(room.y / h as f32);
                let size = egui::vec2(w as f32, h as f32) * scale;
                ui.vertical_centered(|ui| {
                    ui.add_space((room.y - size.y) * 0.5);
                    ui.add(egui::Image::new((id, size)).corner_radius(8.0));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let count =
                            self.photo_due.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32().ceil());
                        if let Some(count) = count.filter(|c| *c > 0.0) {
                            ui.label(RichText::new(format!("Photo in {count:.0}")).strong());
                        }
                        if let Some(recording) = self.recording() {
                            let red = Color32::from_rgb(255, 80, 80);
                            let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot.center(), 5.0, red);
                            ui.colored_label(red, format!("REC {}", crate::sidebar::clock(recording)));
                        }
                        ui.label(RichText::new(line).color(Color32::from_gray(150)));
                    });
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
