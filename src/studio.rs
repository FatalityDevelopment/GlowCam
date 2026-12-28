//! The picture itself, made on a thread of its own. The window only shows it, so calls and
//! recordings keep their full speed while the window is hidden or Windows is locked.

use crate::camera::{Frame, Shared};
use crate::demo;
use crate::face::{Sighting, Steady};
use crate::filter::{Filter, Look, Scene};
use crate::light::{Framing, Light};
use crate::record::{self, Recorder};
use crate::sound::Mic;
use crate::vcam::Viewer;
use eframe::{egui, wgpu};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub enum Ask {
    /// The camera has something new.
    New,
    Style(Look),
    Camera(Option<Arc<Shared>>),
    /// A picture for behind the person: RGBA, cropped to the camera's shape.
    Backdrop(u32, u32, Vec<u8>),
    Photo(PathBuf),
    Record(PathBuf, Mic),
    StopRecording,
    Quit,
}

/// What the window can see of it.
#[derive(Default)]
pub struct Board {
    /// The finished picture and its size. The number goes up when it is a new texture.
    pub picture: Mutex<Option<(wgpu::TextureView, (u32, u32), u64)>>,
    pub state: Mutex<State>,
    /// Whether anyone can see the window. If not, it is not asked to draw.
    pub window: AtomicBool,
}

#[derive(Clone, Default)]
pub struct State {
    pub fps: f32,
    pub presence: f32,
    pub recording: Option<Arc<record::Progress>>,
    /// The last photo taken, or why there is none.
    pub photo: Option<Result<PathBuf, String>>,
}

pub struct Studio {
    pub board: Arc<Board>,
    ask: Sender<Ask>,
    thread: Option<JoinHandle<()>>,
}

impl Studio {
    pub fn open(device: wgpu::Device, queue: wgpu::Queue, look: Look, is_demo: bool, ctx: egui::Context) -> Self {
        let board = Arc::new(Board::default());
        let (ask, inbox) = channel();
        let shown = board.clone();
        let thread = std::thread::Builder::new()
            .name("picture".into())
            .spawn(move || Work::new(device, queue, look, is_demo, shown, ctx).run(&inbox))
            .expect("a thread");
        Self { board, ask, thread: Some(thread) }
    }

    pub fn ask(&self, what: Ask) {
        let _ = self.ask.send(what);
    }

    /// For the camera: call this when there is something new.
    pub fn bell(&self) -> impl Fn() + Send + Sync + use<> {
        let ask = Mutex::new(self.ask.clone());
        move || drop(ask.lock().unwrap().send(Ask::New))
    }
}

impl Drop for Studio {
    /// Waits until a recording is finished, so its file is complete.
    fn drop(&mut self) {
        self.ask(Ask::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Work {
    device: wgpu::Device,
    queue: wgpu::Queue,
    filter: Filter,
    board: Arc<Board>,
    ctx: egui::Context,
    camera: Option<Arc<Shared>>,
    demo: Option<Sighting>,
    look: Look,
    /// Something other than the camera changed, so the same picture has to be drawn again.
    redraw: bool,
    textures: u64,
    last_seq: u64,
    last_frame: Instant,
    /// When the newest picture was taken, on Windows' clock.
    taken: i64,
    steady: Steady,
    /// What the room's light needs, and what is applied while easing towards it.
    light_goal: Light,
    light: Light,
    measured: Instant,
    framing: Framing,
    fps: f32,
    viewer: Viewer,
    photo: Option<PathBuf>,
    recorder: Option<Recorder>,
}

impl Work {
    fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        look: Look,
        is_demo: bool,
        board: Arc<Board>,
        ctx: egui::Context,
    ) -> Self {
        let mut work = Self {
            filter: Filter::new(&device),
            device,
            queue,
            board,
            ctx,
            camera: None,
            demo: is_demo.then(demo::mapped),
            look,
            redraw: true,
            textures: 0,
            last_seq: 0,
            last_frame: Instant::now(),
            taken: 0,
            steady: Steady::default(),
            light_goal: Light::default(),
            light: Light::default(),
            measured: Instant::now() - Duration::from_secs(1),
            framing: Framing::default(),
            fps: 0.0,
            viewer: Viewer::default(),
            photo: None,
            recorder: None,
        };
        if is_demo {
            work.show(&demo::frame(1));
            work.filter.set_person(&work.device, &work.queue, &demo::person());
        }
        work
    }

    fn run(mut self, inbox: &Receiver<Ask>) {
        loop {
            let busy = self.recorder.is_some() || self.viewer.find().is_some();
            let wait = if self.demo.is_some() && busy { 33 } else { 200 };
            match inbox.recv_timeout(Duration::from_millis(wait)) {
                Ok(first) => {
                    // Everything that has piled up counts once, so being slow never adds up.
                    for ask in std::iter::once(first).chain(inbox.try_iter()) {
                        if matches!(ask, Ask::Quit) {
                            return;
                        }
                        self.answer(ask);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if self.recorder.as_ref().is_some_and(Recorder::is_finished) {
                self.recorder = None;
            }
            self.update();
        }
    }

    fn answer(&mut self, ask: Ask) {
        match ask {
            Ask::New | Ask::Quit => {}
            Ask::Style(look) => {
                self.redraw |= self.look != look;
                self.look = look;
            }
            Ask::Camera(camera) => {
                self.camera = camera;
                self.last_seq = 0;
                self.steady = Steady::default();
                self.filter.forget_person(&self.device, &self.queue);
            }
            Ask::Backdrop(w, h, rgba) => {
                self.filter.set_backdrop(&self.device, &self.queue, w, h, &rgba);
                self.redraw = true;
            }
            Ask::Photo(path) => self.photo = Some(path),
            Ask::Record(path, mic) => {
                if self.recorder.is_none() {
                    let recorder = Recorder::start(path, mic);
                    self.board.state.lock().unwrap().recording = Some(recorder.progress.clone());
                    self.recorder = Some(recorder);
                }
            }
            Ask::StopRecording => {
                if let Some(recorder) = &mut self.recorder {
                    recorder.stop();
                }
            }
        }
    }

    fn show(&mut self, frame: &Frame) {
        if self.filter.upload(&self.device, &self.queue, frame) {
            let (view, size) = self.filter.result().expect("just uploaded");
            self.textures += 1;
            *self.board.picture.lock().unwrap() = Some((view.clone(), size, self.textures));
        }
    }

    /// Takes the camera's newest picture, if it has not been drawn yet.
    fn take(&mut self) -> bool {
        if self.demo.is_some() {
            if self.last_frame.elapsed().as_millis() < 30 {
                return false;
            }
            (self.last_frame, self.taken) = (Instant::now(), record::now());
            return true;
        }
        let Some(camera) = &self.camera else { return false };
        let mut frame = camera.frame.lock().unwrap().clone();
        let wanted = self.look.needs_person();
        camera.want_cutout.store(wanted, Ordering::Relaxed);
        let cutout = if wanted { camera.cutout.lock().unwrap().clone() } else { None };
        if let Some(cutout) = cutout {
            if cutout.frame.seq != self.last_seq {
                self.filter.set_person(&self.device, &self.queue, &cutout.mask);
            }
            frame = Some(cutout.frame);
        } else {
            self.filter.forget_person(&self.device, &self.queue);
        }
        let exact = self.look.is_exact();
        camera.want_exact.store(exact, Ordering::Relaxed);
        if exact && !wanted {
            let checked = camera.checked.lock().unwrap().clone();
            frame = checked.or(frame);
        }
        let seen = *camera.sighting.lock().unwrap();
        let Some(frame) = frame.filter(|f| f.seq != self.last_seq) else { return false };
        self.last_seq = frame.seq;
        self.taken = frame.time;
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
        true
    }

    fn update(&mut self) {
        let fresh = self.take();
        if !fresh && !std::mem::take(&mut self.redraw) {
            return;
        }
        self.redraw = false;
        let (face, presence) =
            if self.demo.is_some() { (self.demo, 1.0) } else { (self.steady.face(), self.steady.presence) };
        let (device, queue) = (&self.device, &self.queue);
        let scene = Scene { face, presence, light: self.light, view: self.framing.view() };
        let viewer = self.viewer.find().filter(|_| fresh);
        let recorder = self.recorder.as_ref().filter(|_| fresh);
        let photo = if fresh { self.photo.take() } else { None };
        let send = viewer.is_some() || recorder.is_some() || photo.is_some();
        self.filter.render(device, queue, &self.look, &scene, send);
        if send {
            self.filter.sent(device, |picture| {
                if let Some(viewer) = viewer {
                    viewer.write(picture);
                }
                if let Some(recorder) = recorder {
                    recorder.picture(self.taken, picture);
                }
            });
        }
        if let Some(path) = photo {
            let (size, rgba) = self.filter.photo(device, queue).expect("just drawn");
            let (board, ctx) = (self.board.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let saved = record::save_photo(&path, size, &rgba).map(|()| path);
                board.state.lock().unwrap().photo = Some(saved);
                ctx.request_repaint();
            });
        }
        {
            let mut state = self.board.state.lock().unwrap();
            (state.fps, state.presence) = (self.fps, presence);
        }
        if self.board.window.load(Ordering::Relaxed) {
            self.ctx.request_repaint();
        }
    }
}
