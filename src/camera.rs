//! Webcam capture and camera controls through Windows' own media APIs, plus the face thread.
//! Nothing here saves or sends a frame.

use crate::detect::Detector;
use crate::face::{Found, Sighting};
use crate::lift::Lift;
use crate::mesh::Mapper;
use crate::segment::{self, Segmenter};
use crate::settings::{Controls, Kept};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Devices::Enumeration::{DeviceClass, DeviceInformation};
use windows::Foundation::{IPropertyValue, IReference, TypedEventHandler};
use windows::Graphics::Imaging::{BitmapBufferAccessMode, SoftwareBitmap};
use windows::Media::Capture::Frames::{
    MediaFrameReader, MediaFrameReaderAcquisitionMode, MediaFrameReaderStartStatus, MediaFrameSource,
    MediaFrameSourceKind,
};
use windows::Media::Capture::{
    MediaCapture, MediaCaptureInitializationSettings, MediaCaptureMemoryPreference, StreamingCaptureMode,
};
use windows::Media::Devices::{
    MediaDeviceControl, VideoDeviceController, VideoDeviceControllerGetDevicePropertyStatus,
};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::core::{Array, HSTRING, Interface, Result};

const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;

/// One picture, tightly packed BGRA.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub seq: u64,
    /// When it was taken, on Windows' own clock in 100 ns.
    pub time: i64,
}

impl Frame {
    /// A smaller copy, averaged so nothing flickers, as separate B, G and R pictures of 0..255.
    /// It starts at `from` in the frame, and `scale` frame pixels go into one, across and down.
    /// Anything past the edge of the frame is black.
    pub fn shrink(&self, width: usize, height: usize, from: (f32, f32), scale: (f32, f32)) -> Vec<f32> {
        let (fw, fh) = (self.width as usize, self.height as usize);
        let mut out = vec![0.0; 3 * width * height];
        // Every other pixel is plenty when many are averaged into one.
        let every = |scale: f32| if scale >= 4.0 { 2 } else { 1 };
        let (every_x, every_y) = (every(scale.0), every(scale.1));
        let span = |i: usize, from: f32, scale: f32, limit: usize| {
            let start = (from + i as f32 * scale).floor() as i64;
            let end = ((from + (i + 1) as f32 * scale).floor() as i64).max(start + 1);
            (start.clamp(0, limit as i64) as usize, end.clamp(0, limit as i64) as usize)
        };
        for y in 0..height {
            let (y0, y1) = span(y, from.1, scale.1, fh);
            for x in 0..width {
                let (x0, x1) = span(x, from.0, scale.0, fw);
                if y0 >= y1 || x0 >= x1 {
                    continue;
                }
                let (mut sum, mut count) = ([0_u32; 3], 0_u32);
                for row in (y0..y1).step_by(every_y) {
                    let line = &self.data[(row * fw + x0) * 4..(row * fw + x1) * 4];
                    for px in line.as_chunks::<4>().0.iter().step_by(every_x) {
                        count += 1;
                        for (total, v) in sum.iter_mut().zip(px) {
                            *total += u32::from(*v);
                        }
                    }
                }
                for (channel, total) in sum.into_iter().enumerate() {
                    out[(channel * height + y) * width + x] = total as f32 / count as f32;
                }
            }
        }
        out
    }
}

/// Width, height and a byte for each pixel: 255 is person.
pub type Mask = (u32, u32, Vec<u8>);

/// A frame with the outline of the person in that very frame, so the two never drift apart.
#[derive(Clone)]
pub struct Cutout {
    pub frame: Arc<Frame>,
    pub mask: Arc<Mask>,
}

/// The control that keeps the video at full speed in the dark.
pub const SMOOTH: &str = "Smooth motion";

/// For webcams without that. Exposure is in powers of two of a second: this is 1/32 s, the longest that still gives 30 fps.
pub const SMOOTH_EXPOSURE: f64 = -5.0;

#[derive(Clone, Debug)]
pub struct Control {
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub default: f64,
    pub value: f64,
    pub auto: Option<bool>,
}

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Value(&'static str, f64),
    Auto(&'static str, bool),
    Reset,
}

impl Command {
    fn sets(&self, control: &str) -> bool {
        match self {
            Self::Value(name, _) | Self::Auto(name, _) => *name == control,
            Self::Reset => true,
        }
    }
}

#[derive(Default)]
pub struct Shared {
    pub frame: Mutex<Option<Arc<Frame>>>,
    /// Where the face was in the last few pictures, by the picture's number.
    pub sightings: Mutex<VecDeque<(u64, Option<Sighting>)>>,
    /// Makeup has to sit exactly on the face, so while there is any, pictures wait until it is known
    /// where the face was in them.
    pub want_exact: AtomicBool,
    /// The last few pictures, newest at the back.
    pub recent: Mutex<VecDeque<Arc<Frame>>>,
    /// Set for each new picture. Drawing keeps to this beat, however unevenly the finders finish.
    pub tick: AtomicBool,
    pub controls: Mutex<Vec<Control>>,
    pub status: Mutex<String>,
    pub frames: AtomicU64,
    pub face_checks: AtomicU64,
    pub faces_found: AtomicU64,
    pub face_micros: AtomicU64,
    /// Facts for the self-test: formats offered, the one chosen, and tracker errors.
    pub notes: Mutex<Vec<String>>,
    pub tracker_broken: AtomicBool,
    /// Outlines are only worked out while a background or a tan is chosen.
    pub want_cutout: AtomicBool,
    /// How much the pictures are brightened, in percent.
    pub lifted: AtomicU64,
    /// Whether each picture has to wait for its own outline.
    pub want_background: AtomicBool,
    /// The last few, newest at the back.
    pub cutouts: Mutex<VecDeque<Cutout>>,
    pub cutout_count: AtomicU64,
    pub cutout_micros: AtomicU64,
    pub cutout_broken: AtomicBool,
    /// Every camera there is, as its name and Windows' id for it, and the one in use.
    pub cameras: Mutex<Vec<(String, String)>>,
    pub using: Mutex<String>,
    stop: AtomicBool,
}

/// How many outlines are kept, so that a slow face finder still finds its picture among them.
const KEPT: usize = 8;

/// How many pictures a finder may be behind before the video goes on without it.
const MOST_BEHIND: u64 = 9;

/// What a look needs of the camera.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Needs {
    /// The room is replaced, so the outline has to be from the very same picture.
    pub background: bool,
    /// Any recent outline will do, as for a tan.
    pub outline: bool,
    /// Makeup, so the face has to be from the very same picture.
    pub exact: bool,
}

/// A picture to draw, with what was found in it.
pub struct Ready {
    pub frame: Arc<Frame>,
    pub mask: Option<Arc<Mask>>,
    pub seen: Option<Sighting>,
}

impl Shared {
    pub fn need(&self, needs: Needs) {
        self.want_background.store(needs.background, Ordering::Relaxed);
        self.want_cutout.store(needs.background || needs.outline, Ordering::Relaxed);
        self.want_exact.store(needs.exact, Ordering::Relaxed);
    }

    /// The next picture to draw after number `last`, if one is ready.
    ///
    /// Finding faces and outlines is slow, so not every picture is looked at. Those in between are
    /// drawn as well: they wait for the next one that was, and what is in them is worked out from the
    /// two around them. That keeps the video at full speed for half the work.
    pub fn newest(&self, needs: Needs, last: u64) -> Option<Ready> {
        let recent = self.recent.lock().unwrap();
        let newest = recent.back()?.seq;
        let sightings = self.sightings.lock().unwrap();
        let cutouts = self.cutouts.lock().unwrap();
        // A finder that is far behind has stopped or not started, and must not hold up the picture.
        let alive = |seq: &u64| seq + MOST_BEHIND >= newest;
        let step = |a: Option<u64>, b: u64| a.map_or(1, |a| (b - a).min(4));
        let (mut limit, mut spare) = (newest, 0);
        if needs.exact {
            let mut found = sightings.iter().rev().map(|s| s.0);
            if let Some(seq) = found.next().filter(alive) {
                (limit, spare) = (seq, step(found.next(), seq));
            }
        }
        if needs.background {
            let mut found = cutouts.iter().rev().map(|c| c.frame.seq);
            if let Some(seq) = found.next().filter(alive) {
                (limit, spare) = (limit.min(seq), spare.max(step(found.next(), seq)));
            }
        }
        // Where several wait, they are drawn one by one, unless it is falling behind.
        let frame = recent.iter().find(|f| f.seq > last && f.seq + spare >= limit && f.seq <= limit)?.clone();
        let seen = if needs.exact || needs.background {
            at(&sightings, frame.seq)
        } else {
            sightings.back().and_then(|s| s.1)
        };
        let mask = if needs.background {
            outline_at(&cutouts, frame.seq)
        } else {
            cutouts.back().filter(|_| needs.outline).map(|c| c.mask.clone())
        };
        Some(Ready { frame, mask, seen })
    }

    /// Takes in a new picture from the camera.
    fn arrived(&self, frame: Arc<Frame>) {
        *self.frame.lock().unwrap() = Some(frame.clone());
        let mut recent = self.recent.lock().unwrap();
        recent.push_back(frame);
        if recent.len() > MOST_BEHIND as usize {
            recent.pop_front();
        }
        self.tick.store(true, Ordering::Relaxed);
    }

    fn saw(&self, seq: u64, sighting: Option<Sighting>) {
        let mut sightings = self.sightings.lock().unwrap();
        sightings.push_back((seq, sighting));
        if sightings.len() > 12 {
            sightings.pop_front();
        }
    }

    fn note(&self, text: String) {
        self.notes.lock().unwrap().push(text);
    }
}

pub struct Camera {
    pub shared: Arc<Shared>,
    pub commands: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Camera {
    /// Opens the wanted camera, or the first one if it is not plugged in. `kept` holds its controls
    /// as they were left, by camera. `on_frame` runs whenever there is something new to draw.
    pub fn open(
        wanted: Option<String>,
        kept: BTreeMap<String, Controls>,
        on_frame: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let on_frame: Arc<dyn Fn() + Send + Sync> = Arc::new(on_frame);
        let shared = Arc::new(Shared::default());
        *shared.status.lock().unwrap() = "Starting the camera…".into();
        let (commands, inbox) = channel();
        let state = shared.clone();
        let thread = std::thread::spawn(move || {
            if let Err(e) = run(&state, &inbox, &on_frame, wanted.as_deref(), &kept) {
                *state.status.lock().unwrap() = explain(&e);
                on_frame();
            }
        });
        Self { shared, commands, thread: Some(thread) }
    }
}

impl Camera {
    /// A picture file in place of a webcam.
    pub fn picture(path: PathBuf, wanted: Option<&str>, on_frame: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        *shared.status.lock().unwrap() = "Starting the camera…".into();
        let (commands, inbox) = channel();
        let (state, second) = (shared.clone(), wanted == Some(PICTURES[1].1));
        let thread = std::thread::spawn(move || run_picture(&state, &inbox, &on_frame, &path, second));
        Self { shared, commands, thread: Some(thread) }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn explain(e: &windows::core::Error) -> String {
    if e.code().0 == E_ACCESSDENIED {
        "Windows is blocking the camera. Turn on Settings > Privacy & security > Camera > \
         Let desktop apps access your camera."
            .into()
    } else {
        format!("The camera could not be opened: {e}")
    }
}

fn run(
    shared: &Arc<Shared>,
    inbox: &Receiver<Command>,
    on_frame: &Arc<dyn Fn() + Send + Sync>,
    wanted: Option<&str>,
    kept: &BTreeMap<String, Controls>,
) -> Result<()> {
    let settings = MediaCaptureInitializationSettings::new()?;
    settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
    settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
    let cameras = real_cameras()?;
    *shared.cameras.lock().unwrap() = cameras.clone();
    let chosen = cameras.iter().find(|(_, id)| Some(id.as_str()) == wanted).or(cameras.first());
    let Some((_, id)) = chosen else {
        *shared.status.lock().unwrap() = "No camera was found.".into();
        on_frame();
        return Ok(());
    };
    *shared.using.lock().unwrap() = id.clone();
    settings.SetVideoDeviceId(&HSTRING::from(id))?;
    let capture = MediaCapture::new()?;
    capture.InitializeWithSettingsAsync(&settings)?.join()?;

    let Some(source) = colour_source(&capture)? else {
        *shared.status.lock().unwrap() = "No colour camera was found.".into();
        on_frame();
        return Ok(());
    };
    choose_format(&source, shared)?;

    let device = capture.VideoDeviceController()?;
    *shared.controls.lock().unwrap() = read_controls(&device);

    let reader = capture.CreateFrameReaderWithSubtypeAsync(&source, &HSTRING::from("BGRA8"))?.join()?;
    reader.SetAcquisitionMode(MediaFrameReaderAcquisitionMode::Realtime)?;
    let (ready_tx, ready) = sync_channel::<()>(1);
    let token = reader.FrameArrived(&TypedEventHandler::new(move |_, _| {
        let _ = ready_tx.try_send(());
        Ok(())
    }))?;
    let started = reader.StartAsync()?.join()?;
    if started != MediaFrameReaderStartStatus::Success {
        *shared.status.lock().unwrap() = "The camera would not start. Another app may be using it.".into();
        on_frame();
        return Ok(());
    }

    let finders = Finders::start(shared);
    let auto_exposure = shared.controls.lock().unwrap().iter().any(|c| c.name == "Exposure" && c.auto.is_some());
    // The controls go back to how the person left them on this camera.
    let kept = kept.get(id);
    // What was changed without being asked goes back at the end, for other apps.
    let mut borrowed = Vec::new();
    for control in shared.controls.lock().unwrap().iter() {
        let command = match kept.and_then(|k| k.get(control.name)) {
            Some(Kept::Auto) => Command::Auto(control.name, true),
            Some(Kept::Value(v)) => Command::Value(control.name, v.clamp(control.min, control.max)),
            // A crash may have left it on what Smooth motion had chosen.
            None if control.name == "Exposure" && control.auto.is_some() => Command::Auto(control.name, true),
            None if [SMOOTH, "Brightness", "Contrast"].contains(&control.name) && control.value != control.default => {
                borrowed.push(Command::Value(control.name, control.value));
                Command::Value(control.name, control.default)
            }
            None => continue,
        };
        apply(&device, &[], &command);
    }
    *shared.controls.lock().unwrap() = read_controls(&device);
    let watch_speed = !kept.is_some_and(|k| k.contains_key("Exposure"))
        && !shared.controls.lock().unwrap().iter().any(|c| c.name == SMOOTH);
    let result = pump(shared, inbox, &**on_frame, &reader, &ready, &device, &finders, watch_speed, &mut borrowed);

    // Other apps would be left with a dark webcam otherwise.
    if auto_exposure {
        apply(&device, &shared.controls.lock().unwrap(), &Command::Auto("Exposure", true));
    }
    for command in &borrowed {
        apply(&device, &[], command);
    }
    finders.stop();
    let _ = reader.RemoveFrameArrived(token);
    if let Ok(stop) = reader.StopAsync() {
        let _ = stop.join();
    }
    let _ = capture.Close();
    result
}

/// The threads that look for the face and the outline.
struct Finders {
    faces: SyncSender<Arc<Frame>>,
    cutter: SyncSender<Arc<Frame>>,
    threads: [JoinHandle<()>; 2],
}

impl Finders {
    fn start(shared: &Arc<Shared>) -> Self {
        let ((faces, face_inbox), (cutter, cut_inbox)) = (sync_channel(1), sync_channel(1));
        let (one, two) = (shared.clone(), shared.clone());
        let named = |name: &str| std::thread::Builder::new().name(name.into());
        let threads = [
            named("faces").spawn(move || track_faces(&one, &face_inbox)).expect("a thread"),
            named("outline").spawn(move || cut_out(&two, &cut_inbox)).expect("a thread"),
        ];
        Self { faces, cutter, threads }
    }

    /// Puts a new picture up to be drawn, and has it looked at.
    fn hand_out(&self, shared: &Shared, frame: Frame) {
        let frame = Arc::new(frame);
        shared.frames.store(frame.seq, Ordering::Relaxed);
        shared.arrived(frame.clone());
        shared.status.lock().unwrap().clear();
        // The tracker takes the newest frame when it is free; it never holds up the picture.
        let _ = self.faces.try_send(frame.clone());
        if shared.want_cutout.load(Ordering::Relaxed) {
            let background = shared.want_background.load(Ordering::Relaxed);
            // A tan is fine with an outline that is a moment old, which saves a lot of work.
            if frame.seq.is_multiple_of(if background { 2 } else { 3 }) {
                let _ = self.cutter.try_send(frame);
            }
        } else {
            shared.cutouts.lock().unwrap().clear();
        }
    }

    fn stop(self) {
        drop((self.faces, self.cutter));
        for thread in self.threads {
            let _ = thread.join();
        }
    }
}

/// `glowcam --picture FILE`: the picture over and over, looked at like any webcam's. Windows'
/// cameras are never asked for here, whatever goes wrong with the file.
fn run_picture(shared: &Arc<Shared>, inbox: &Receiver<Command>, on_frame: &dyn Fn(), path: &Path, second: bool) {
    let Ok(picture) = image::open(path) else {
        *shared.status.lock().unwrap() = format!("{} could not be opened as a JPG or PNG picture.", path.display());
        return on_frame();
    };
    let (width, height) = (1280, 720);
    let mut picture = picture.resize_to_fill(width, height, image::imageops::FilterType::Triangle).into_rgba8();
    if second {
        image::imageops::flip_horizontal_in_place(&mut picture);
    }
    let mut data = picture.into_raw();
    data.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px.swap(0, 2));
    *shared.cameras.lock().unwrap() = PICTURES.map(|(name, id)| (name.into(), id.into())).into();
    *shared.using.lock().unwrap() = PICTURES[usize::from(second)].1.into();
    *shared.controls.lock().unwrap() = pretend_controls();
    let finders = Finders::start(shared);
    for seq in 1.. {
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        for command in inbox.try_iter() {
            pretend(&mut shared.controls.lock().unwrap(), &command);
        }
        finders.hand_out(shared, Frame { width, height, data: data.clone(), seq, time: crate::record::now() });
        on_frame();
        std::thread::sleep(Duration::from_millis(33));
    }
    finders.stop();
}

/// The cameras `--picture` offers, as name and id. The second one has the picture the other way round.
pub const PICTURES: [(&str, &str); 2] = [("Picture", "picture-1"), ("Picture, turned", "picture-2")];

/// A webcam that can do everything. They move and are kept, but change nothing in the picture.
pub fn pretend_controls() -> Vec<Control> {
    let control = |name, min, max, step, default, has_auto: bool| Control {
        name,
        min,
        max,
        step,
        default,
        value: default,
        auto: has_auto.then_some(true),
    };
    vec![
        control("Exposure", -11.0, -2.0, 1.0, -6.0, true),
        control("Brightness", 0.0, 255.0, 1.0, 128.0, false),
        control("Contrast", 0.0, 255.0, 1.0, 128.0, false),
        control("White balance", 2000.0, 6500.0, 10.0, 4000.0, true),
        control("Hue", -180.0, 180.0, 1.0, 0.0, false),
        control("Backlight", 0.0, 1.0, 1.0, 0.0, false),
        control("Focus", 0.0, 250.0, 5.0, 0.0, true),
        control("Zoom", 100.0, 500.0, 1.0, 100.0, false),
        control("Pan", -10.0, 10.0, 1.0, 0.0, false),
        control("Tilt", -10.0, 10.0, 1.0, 0.0, false),
        control(SMOOTH, 0.0, 1.0, 1.0, 1.0, false),
    ]
}

fn pretend(controls: &mut [Control], command: &Command) {
    for control in controls.iter_mut().filter(|c| command.sets(c.name)) {
        match command {
            Command::Value(_, value) => {
                (control.value, control.auto) = (*value, control.auto.map(|_| false));
            }
            Command::Auto(_, on) => control.auto = control.auto.map(|_| *on),
            Command::Reset => (control.value, control.auto) = (control.default, control.auto.map(|_| true)),
        }
    }
}

/// Whether the video keeps its speed in the dark, or None if this webcam gives no say in it.
pub fn is_smooth(controls: &[Control]) -> Option<bool> {
    if let Some(smooth) = controls.iter().find(|c| c.name == SMOOTH) {
        return Some(smooth.value > 0.5);
    }
    let exposure = controls.iter().find(|c| c.name == "Exposure")?;
    exposure.auto.map(|auto| !auto && exposure.value <= SMOOTH_EXPOSURE)
}

/// What to tell the camera for that.
pub fn make_smooth(controls: &[Control], on: bool) -> Option<Command> {
    if controls.iter().any(|c| c.name == SMOOTH) {
        return Some(Command::Value(SMOOTH, f64::from(u8::from(on))));
    }
    let exposure = controls.iter().find(|c| c.name == "Exposure" && c.auto.is_some())?;
    Some(if on {
        Command::Value("Exposure", SMOOTH_EXPOSURE.clamp(exposure.min, exposure.max))
    } else {
        Command::Auto("Exposure", true)
    })
}

/// How far the light parts of a picture are from the dark ones, 0 to 255.
pub fn contrast(frame: &Frame) -> f32 {
    let mut light: Vec<u8> = frame.data.as_chunks::<4>().0.iter().step_by(89).map(|px| px[1]).collect();
    light.sort_unstable();
    let at = |percent: usize| light.get(light.len() * percent / 100).map_or(0.0, |v| f32::from(*v));
    at(98) - at(10)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// The person has chosen, or it does not work here.
    Off,
    Watching,
    /// A shorter exposure is on, but its pictures are not shown yet.
    Trying {
        value: f64,
        since: Instant,
    },
    Chosen,
    /// It was too dark, and automatic is on its way back.
    Returning {
        since: Instant,
    },
}

/// In a dim room automatic exposure can take a webcam from 30 to 7 fps, so a shorter one is tried. In
/// a room that is too dark this leaves nothing of the picture but grey, and then it is put back.
struct Smoother {
    step: Step,
    /// The contrast with automatic exposure.
    before: f32,
    counted: u32,
    since: Option<Instant>,
}

impl Smoother {
    fn new(on: bool) -> Self {
        Self { step: if on { Step::Watching } else { Step::Off }, before: 0.0, counted: 0, since: None }
    }

    /// Looks at the next picture. Returns what to change on the camera, and whether to show the picture.
    fn see(&mut self, now: Instant, exposure: &Control, contrast: impl Fn() -> f32) -> (Option<Command>, bool) {
        let auto = Command::Auto("Exposure", true);
        // Both sides of a change need a moment before the pictures show it.
        let settled = |since: Instant| now - since > Duration::from_millis(700);
        match self.step {
            Step::Off => {}
            Step::Watching | Step::Chosen => {
                let since = *self.since.get_or_insert(now);
                self.counted += 1;
                let passed = now - since;
                if passed <= Duration::from_secs(2) {
                    return (None, true);
                }
                let fps = f64::from(self.counted) / passed.as_secs_f64();
                (self.counted, self.since) = (0, Some(now));
                if self.step == Step::Chosen {
                    // The light may have gone since.
                    if contrast() < 0.25 * self.before {
                        self.step = Step::Returning { since: now };
                        return (Some(auto), false);
                    }
                } else if fps < 20.0 && exposure.auto == Some(true) {
                    self.before = contrast();
                    let value = SMOOTH_EXPOSURE.clamp(exposure.min, exposure.max);
                    self.step = Step::Trying { value, since: now };
                    return (Some(Command::Value("Exposure", value)), false);
                }
            }
            Step::Trying { since, .. } if !settled(since) => return (None, false),
            Step::Trying { value, .. } => {
                (self.counted, self.since) = (0, None);
                if contrast() >= 0.4 * self.before {
                    self.step = Step::Chosen;
                } else if value < SMOOTH_EXPOSURE + 1.0 && value < exposure.max {
                    // Twice as long gives half the speed, which is still better than automatic.
                    let value = (value + 1.0).min(exposure.max);
                    self.step = Step::Trying { value, since: now };
                    return (Some(Command::Value("Exposure", value)), false);
                } else {
                    self.step = Step::Returning { since: now };
                    return (Some(auto), false);
                }
            }
            Step::Returning { since } => {
                // Not for long, in case the light really is gone.
                if contrast() < 0.7 * self.before && now - since < Duration::from_secs(2) {
                    return (None, false);
                }
                self.step = Step::Off;
            }
        }
        (None, true)
    }
}

#[allow(clippy::too_many_arguments)]
fn pump(
    shared: &Shared,
    inbox: &Receiver<Command>,
    on_frame: &dyn Fn(),
    reader: &MediaFrameReader,
    ready: &Receiver<()>,
    device: &VideoDeviceController,
    finders: &Finders,
    watch_speed: bool,
    borrowed: &mut Vec<Command>,
) -> Result<()> {
    go_first();
    let mut last = Instant::now();
    let mut smoother = Smoother::new(watch_speed);
    let mut lift = Lift::default();
    while !shared.stop.load(Ordering::Relaxed) {
        let mut changed = false;
        for command in inbox.try_iter() {
            changed = true;
            borrowed.retain(|c| !matches!(c, Command::Value(name, _) if command.sets(name)));
            if command.sets("Exposure") {
                smoother.step = Step::Off;
            }
            apply(device, &shared.controls.lock().unwrap(), &command);
        }
        if changed {
            *shared.controls.lock().unwrap() = read_controls(device);
        }

        match ready.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => {
                if last.elapsed() > Duration::from_secs(3) {
                    *shared.status.lock().unwrap() = "The camera has stopped sending pictures.".into();
                    on_frame();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // An empty frame comes back as an error, and just means "wait for the next one".
        let Ok(newest) = reader.TryAcquireLatestFrame() else { continue };
        let Ok(bitmap) = newest.VideoMediaFrame().and_then(|v| v.SoftwareBitmap()) else { continue };
        // Some cameras count from another moment, so a time that cannot be right is not used.
        let now = crate::record::now();
        let time = newest.SystemRelativeTime().and_then(|t| t.Value()).map_or(now, |t| t.duration);
        let time = if (0..5_000_000).contains(&(now - time)) { time } else { now };
        let seq = shared.frames.load(Ordering::Relaxed) + 1;
        let mut frame = copy(&bitmap, seq, time)?;
        last = Instant::now();
        let find = |name| shared.controls.lock().unwrap().iter().find(|c| c.name == name).cloned();
        let exposure = find("Exposure");
        let fast =
            find(SMOOTH).is_some_and(|c| c.value > 0.5) || exposure.as_ref().is_some_and(|e| e.auto == Some(false));
        if let Some(exposure) = exposure {
            let (command, show) = smoother.see(last, &exposure, || contrast(&frame));
            if let Some(command) = command {
                let mut controls = shared.controls.lock().unwrap();
                apply(device, &controls, &command);
                *controls = read_controls(device);
            }
            if !show {
                continue;
            }
        }
        if fast {
            lift.apply(&mut frame);
        } else {
            lift.reset();
        }
        shared.lifted.store((lift.amount * 100.0) as u64, Ordering::Relaxed);
        finders.hand_out(shared, frame);
        on_frame();
    }
    Ok(())
}

/// Every camera but our own virtual one, which would only show GlowCam to itself.
fn real_cameras() -> Result<Vec<(String, String)>> {
    let mut cameras = Vec::new();
    for device in DeviceInformation::FindAllAsyncDeviceClass(DeviceClass::VideoCapture)?.join()? {
        let name = device.Name()?.to_string_lossy();
        if device.IsEnabled()? && !name.starts_with(crate::vcam::CAMERA_NAME) {
            cameras.push((name, device.Id()?.to_string_lossy()));
        }
    }
    Ok(cameras)
}

fn colour_source(capture: &MediaCapture) -> Result<Option<MediaFrameSource>> {
    for pair in capture.FrameSources()? {
        let source = pair.Value()?;
        if source.Info()?.SourceKind()? == MediaFrameSourceKind::Color {
            return Ok(Some(source));
        }
    }
    Ok(None)
}

/// The largest picture up to 1080p that still runs at 24 fps or more.
fn choose_format(source: &MediaFrameSource, shared: &Shared) -> Result<()> {
    let mut best = None;
    for format in source.SupportedFormats()? {
        let video = format.VideoFormat()?;
        let (w, h) = (video.Width()?, video.Height()?);
        let rate = format.FrameRate()?;
        let fps = f64::from(rate.Numerator()?) / f64::from(rate.Denominator()?.max(1));
        shared.note(format!("offers {:?} {w}x{h} at {fps:.0}", format.Subtype()?));
        if h > 1080 {
            continue;
        }
        let score = (fps >= 24.0, w * h, fps as u32);
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, format));
        }
    }
    if let Some((_, format)) = best {
        source.SetFormatAsync(&format)?.join()?;
        let video = format.VideoFormat()?;
        shared.note(format!("chose {:?} {}x{}", format.Subtype()?, video.Width()?, video.Height()?));
    }
    Ok(())
}

fn copy(bitmap: &SoftwareBitmap, seq: u64, time: i64) -> Result<Frame> {
    let buffer = bitmap.LockBuffer(BitmapBufferAccessMode::Read)?;
    let plane = buffer.GetPlaneDescription(0)?;
    let reference = buffer.CreateReference()?;
    let access: IMemoryBufferByteAccess = reference.cast()?;
    let (mut ptr, mut len) = (std::ptr::null_mut(), 0);
    unsafe { access.GetBuffer(&mut ptr, &mut len)? };
    // SAFETY: Windows keeps this memory valid until `reference` is dropped, after the last use.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };

    let (w, h) = (plane.Width as usize, plane.Height as usize);
    let mut data = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        data.extend_from_slice(&bytes[plane.StartIndex as usize + y * plane.Stride as usize..][..w * 4]);
    }
    Ok(Frame { width: w as u32, height: h as u32, data, seq, time })
}

/// Lets this thread go before ordinary ones, such as the one drawing the window. Resizing the window
/// keeps that one very busy, and the picture should not suffer.
pub fn go_first() {
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
}

fn track_faces(shared: &Shared, inbox: &Receiver<Arc<Frame>>) {
    go_first();
    let mut tracker = match Detector::new() {
        Ok(tracker) => tracker,
        Err(e) => {
            shared.tracker_broken.store(true, Ordering::Relaxed);
            return shared.note(format!("face tracker would not start: {e}"));
        }
    };
    // Without the face map there is no makeup, but everything else still works.
    let mut mapper = Mapper::new().map_err(|e| shared.note(format!("face map would not start: {e}"))).ok();
    let mut failed = false;
    let (mut skip, mut before, mut checks) = (0, None::<Sighting>, 0_u32);
    while let Ok(frame) = inbox.recv() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let began = Instant::now();
        checks += 1;
        // The map keeps hold of the face by itself. Now and then the whole picture is searched
        // again, in case someone nearer has arrived.
        if checks.is_multiple_of(90) {
            mapper.iter_mut().for_each(Mapper::forget);
        }
        let found = match look_for(&mut tracker, mapper.as_mut(), &frame) {
            Ok(found) => found,
            Err(e) => {
                if !failed {
                    shared.note(format!("face tracker failed: {e}"));
                }
                failed = true;
                shared.tracker_broken.store(true, Ordering::Relaxed);
                continue;
            }
        };
        shared.tracker_broken.store(false, Ordering::Relaxed);
        failed = false;
        shared.face_micros.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
        shared.face_checks.fetch_add(1, Ordering::Relaxed);
        if found.is_some() {
            shared.faces_found.fetch_add(1, Ordering::Relaxed);
        }
        let now = found.map(|(found, map)| Sighting::new(&frame, found, map));
        let still = match (before, now) {
            (Some(a), Some(b)) => furthest(&a, &b) < 0.006 * b.face.w,
            (None, None) => true,
            _ => false,
        };
        // The map takes a while. Every other picture is plenty, as the ones in between are worked out.
        let exact = shared.want_exact.load(Ordering::Relaxed);
        skip = 1 + u32::from(still && !exact);
        before = now;
        shared.saw(frame.seq, now);
    }
}

/// The face as it was in picture `seq`. If that one was not looked at, it is worked out from the ones
/// before and after it.
fn at(sightings: &VecDeque<(u64, Option<Sighting>)>, seq: u64) -> Option<Sighting> {
    let after = sightings.iter().position(|(s, _)| *s >= seq);
    let Some(after) = after else { return sightings.back()?.1 };
    let (next, b) = &sightings[after];
    let Some((was, a)) = after.checked_sub(1).map(|i| &sightings[i]) else { return *b };
    match (a, b) {
        (Some(a), Some(b)) if *next > seq => {
            let part = |from: u64, to: u64| (seq - from) as f32 / (to - from) as f32;
            let straight = a.towards(b, part(*was, *next));
            // A head rarely moves in a straight line, so the one before those bends it into a curve.
            match after.checked_sub(2).map(|i| &sightings[i]) {
                Some((first, Some(z))) if first + 12 > seq => {
                    Some(z.towards(a, part(*first, *was)).towards(&straight, part(*first, *next)))
                }
                _ => Some(straight),
            }
        }
        _ => *b,
    }
}

/// The outline in picture `seq`, halfway between its neighbours if it was not looked at itself.
fn outline_at(cutouts: &VecDeque<Cutout>, seq: u64) -> Option<Arc<Mask>> {
    let after = cutouts.iter().position(|c| c.frame.seq >= seq);
    let Some(after) = after else { return cutouts.back().map(|c| c.mask.clone()) };
    let b = &cutouts[after];
    let a = after.checked_sub(1).map(|i| &cutouts[i]).filter(|a| b.frame.seq > seq && a.frame.seq + 4 > seq);
    let Some(a) = a else { return Some(b.mask.clone()) };
    let half = |(a, b): (&u8, &u8)| a.midpoint(*b);
    Some(Arc::new((b.mask.0, b.mask.1, a.mask.2.iter().zip(&b.mask.2).map(half).collect())))
}

type Seen = Option<(Found, Option<crate::mesh::Map>)>;

fn look_for(tracker: &mut Detector, mapper: Option<&mut Mapper>, frame: &Frame) -> Result<Seen> {
    let Some(mapper) = mapper else { return Ok(tracker.track(frame)?.map(|found| (found, None))) };
    let mut map = mapper.follow(frame)?;
    if map.is_none() {
        let Some(found) = tracker.track(frame)? else { return Ok(None) };
        map = mapper.start(frame, &found)?;
        if map.is_none() {
            return Ok(Some((found, None)));
        }
    }
    Ok(map.map(|map| (Found::from_map(&map), Some(map))))
}

/// How far any part of the face has moved. Lips count too, so lipstick keeps up with talking.
fn furthest(a: &Sighting, b: &Sighting) -> f32 {
    let far = |[ax, ay]: [f32; 2], [bx, by]: [f32; 2]| (ax - bx).hypot(ay - by);
    match (&a.map, &b.map) {
        (Some(a), Some(b)) => a.iter().zip(b).map(|(a, b)| far(*a, *b)).fold(0.0, f32::max),
        _ => far([a.face.x, a.face.y], [b.face.x, b.face.y]),
    }
}

fn cut_out(shared: &Shared, inbox: &Receiver<Arc<Frame>>) {
    go_first();
    let fail = |e: String| {
        if !shared.cutout_broken.swap(true, Ordering::Relaxed) {
            shared.note(format!("background finder failed: {e}"));
        }
    };
    let mut segmenter = match Segmenter::new() {
        Ok(s) => s,
        Err(e) => return fail(e.to_string()),
    };
    let mut last = 0;
    while let Ok(frame) = inbox.recv() {
        if frame.seq > last + 15 {
            segmenter.reset();
        }
        last = frame.seq;
        let began = Instant::now();
        match segmenter.person(&frame) {
            Ok(mask) => {
                shared.cutout_broken.store(false, Ordering::Relaxed);
                shared.cutout_micros.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
                shared.cutout_count.fetch_add(1, Ordering::Relaxed);
                let mask = Arc::new((segment::WIDTH as u32, segment::HEIGHT as u32, mask));
                let mut cutouts = shared.cutouts.lock().unwrap();
                cutouts.push_back(Cutout { frame, mask });
                if cutouts.len() > KEPT {
                    cutouts.pop_front();
                }
            }
            Err(e) => fail(e.to_string()),
        }
    }
}

type Getter = fn(&VideoDeviceController) -> Result<MediaDeviceControl>;

const CONTROLS: [(&str, Getter); 10] = [
    ("Exposure", VideoDeviceController::Exposure),
    ("Brightness", VideoDeviceController::Brightness),
    ("Contrast", VideoDeviceController::Contrast),
    ("White balance", VideoDeviceController::WhiteBalance),
    ("Hue", VideoDeviceController::Hue),
    ("Backlight", VideoDeviceController::BacklightCompensation),
    ("Focus", VideoDeviceController::Focus),
    ("Zoom", VideoDeviceController::Zoom),
    ("Pan", VideoDeviceController::Pan),
    ("Tilt", VideoDeviceController::Tilt),
];

/// Every control a webcam may have, besides Smooth motion.
pub fn control_names() -> impl Iterator<Item = &'static str> {
    CONTROLS.iter().map(|(name, _)| *name)
}

/// Only what this camera really supports.
fn read_controls(device: &VideoDeviceController) -> Vec<Control> {
    let mut controls: Vec<Control> =
        CONTROLS.iter().filter_map(|(name, get)| read_control(name, &get(device).ok()?).ok()?).collect();
    if let Some(on) = smooth(device) {
        let value = f64::from(u8::from(on));
        controls.push(Control { name: SMOOTH, min: 0.0, max: 1.0, step: 1.0, default: 1.0, value, auto: None });
    }
    controls
}

/// Most webcams have a switch that Windows gives no name to: whether automatic exposure may slow the
/// video down to gather light. This asks for it the way drivers do, as a KSPROPERTY of
/// PROPSETID_VIDCAP_CAMERACONTROL called KSPROPERTY_CAMERACONTROL_AUTO_EXPOSURE_PRIORITY.
fn priority(flags: u8) -> [u8; 24] {
    let mut key = [0; 24];
    key[..16].copy_from_slice(&[
        0x70, 0x33, 0xE1, 0xC6, 0xAC, 0x30, 0xD0, 0x11, 0xA1, 0x8C, 0x00, 0xA0, 0xC9, 0x11, 0x89, 0x56,
    ]);
    (key[16], key[20]) = (19, flags);
    key
}

/// Whether the video keeps its speed in the dark, or None if the webcam has no such switch.
fn smooth(device: &VideoDeviceController) -> Option<bool> {
    let size: IReference<u32> = 64_u32.into();
    let result = device.GetDevicePropertyByExtendedId(&priority(1), &size).ok()?;
    if result.Status().ok()? != VideoDeviceControllerGetDevicePropertyStatus::Success {
        return None;
    }
    let mut bytes = Array::<u8>::new();
    result.Value().ok()?.cast::<IPropertyValue>().ok()?.GetUInt8Array(&mut bytes).ok()?;
    bytes.get(24).map(|slows| *slows == 0)
}

fn set_smooth(device: &VideoDeviceController, on: bool) {
    // The value goes after a copy of the key. Shorter than this is refused.
    let mut data = [0; 64];
    data[..24].copy_from_slice(&priority(2));
    (data[24], data[28]) = (u8::from(!on), 2);
    let _ = device.SetDevicePropertyByExtendedId(&priority(2), &data);
}

fn read_control(name: &'static str, control: &MediaDeviceControl) -> Result<Option<Control>> {
    let caps = control.Capabilities()?;
    if !caps.Supported()? || caps.Max()? <= caps.Min()? {
        return Ok(None);
    }
    let mut value = caps.Default()?;
    control.TryGetValue(&mut value)?;
    let mut auto = false;
    let has_auto = caps.AutoModeSupported()? && control.TryGetAuto(&mut auto)?;
    Ok(Some(Control {
        name,
        min: caps.Min()?,
        max: caps.Max()?,
        step: caps.Step()?.max(f64::EPSILON),
        default: caps.Default()?,
        value,
        auto: has_auto.then_some(auto),
    }))
}

fn apply(device: &VideoDeviceController, controls: &[Control], command: &Command) {
    let find = |name| CONTROLS.iter().find(|(n, _)| *n == name).and_then(|(_, get)| get(device).ok());
    match command {
        Command::Value(SMOOTH, value) => set_smooth(device, *value > 0.5),
        Command::Value(name, value) => {
            if let Some(c) = find(*name) {
                let _ = c.TrySetAuto(false);
                let _ = c.TrySetValue(*value);
            }
        }
        Command::Auto(name, on) => {
            if let Some(c) = find(*name) {
                let _ = c.TrySetAuto(*on);
            }
        }
        Command::Reset => {
            for control in controls {
                if control.name == SMOOTH {
                    set_smooth(device, true);
                }
                if let Some(c) = find(control.name) {
                    let _ = c.TrySetValue(control.default);
                    if control.auto.is_some() {
                        let _ = c.TrySetAuto(true);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a pretend webcam for 12 seconds, whose pictures have `contrast(exposure)`, where None is
    /// automatic at 8 fps. Returns its last exposure and the lowest contrast that was shown.
    fn smooth(contrast: impl Fn(Option<f64>, f32) -> f32) -> (Option<f64>, f32) {
        let mut smoother = Smoother::new(true);
        let (start, mut at, mut lowest) = (Instant::now(), 0.0_f32, f32::MAX);
        let mut control = read_controls_for_test();
        let mut value = None;
        while at < 12.0 {
            at += if value.is_some() { 0.033 } else { 0.125 };
            let now = start + Duration::from_secs_f32(at);
            let (command, show) = smoother.see(now, &control, || contrast(value, at));
            if show {
                lowest = lowest.min(contrast(value, at));
            }
            match command {
                Some(Command::Value(_, v)) => value = Some(v),
                Some(Command::Auto(..)) => value = None,
                _ => {}
            }
            control.auto = Some(value.is_none());
        }
        (value, lowest)
    }

    fn read_controls_for_test() -> Control {
        Control { name: "Exposure", min: -8.0, max: 0.0, step: 1.0, default: -6.0, value: -5.0, auto: Some(true) }
    }

    #[test]
    fn smooth_motion_never_costs_the_picture() {
        // The numbers of a real webcam in a dark room: with a shorter exposure all is one grey.
        let dark = smooth(|value, _| if value.is_some() { 1.0 } else { 137.0 });
        assert_eq!(dark, (None, 137.0), "back to automatic, and the grey was never shown");
        let dim = smooth(|value, _| if value.is_some() { 80.0 } else { 137.0 });
        assert_eq!(dim, (Some(SMOOTH_EXPOSURE), 80.0), "enough light for it");
        let between = smooth(|value, _| value.map_or(137.0, |v| if v < -4.5 { 20.0 } else { 70.0 }));
        assert_eq!(between, (Some(SMOOTH_EXPOSURE + 1.0), 70.0), "half as fast is the best here");
        let evening = smooth(|value, at| if value.is_some() && at > 6.0 { 5.0 } else { 137.0 });
        assert_eq!(evening.0, None, "goes back when the light goes");
    }
    use crate::demo;

    /// How far the drawn face has been pushed sideways in picture `seq`, in pixels.
    fn push(seq: u64) -> i32 {
        ((seq as f32 * 0.21).sin() * 90.0) as i32
    }

    fn pushed(from: &Frame, seq: u64) -> Frame {
        let (w, by) = (from.width as i32, push(seq));
        let mut data = Vec::with_capacity(from.data.len());
        for row in from.data.chunks_exact(from.width as usize * 4) {
            for x in 0..w {
                let at = (x - by).clamp(0, w - 1) as usize * 4;
                data.extend_from_slice(&row[at..at + 4]);
            }
        }
        Frame { width: from.width, height: from.height, data, seq, time: seq as i64 * 333_333 }
    }

    #[test]
    fn every_picture_is_drawn_once_what_it_needs_is_there() {
        let shared = Shared::default();
        let frame = |seq| Arc::new(Frame { width: 1, height: 1, data: vec![0; 4], seq, time: 0 });
        let cut = |seq, v| Cutout { frame: frame(seq), mask: Arc::new((1, 1, vec![v])) };
        (1..=9).for_each(|seq| shared.arrived(frame(seq)));
        let drawn = |background, outline, exact, last| {
            shared.newest(Needs { background, outline, exact }, last).map(|r| (r.frame.seq, r.mask.map(|m| m.2[0])))
        };
        assert_eq!(drawn(true, true, true, 0), Some((9, None)), "nothing to wait for yet");
        shared.cutouts.lock().unwrap().extend([cut(4, 100), cut(6, 200)]);
        [3, 5, 7].into_iter().for_each(|seq| shared.saw(seq, None));
        assert_eq!(drawn(false, true, false, 8), Some((9, Some(200))), "a tan uses the newest picture");
        assert_eq!(drawn(false, false, true, 5), Some((6, None)), "the one in between is not left out");
        assert_eq!(drawn(false, false, true, 6), Some((7, None)));
        assert_eq!(drawn(false, false, true, 7), None, "its face is not known yet");
        assert_eq!(drawn(true, false, true, 4), Some((5, Some(150))), "halfway between two outlines");
        assert_eq!(drawn(true, false, true, 6), None, "7 has a face but no outline");
        (10..=20).for_each(|seq| shared.arrived(frame(seq)));
        assert_eq!(drawn(true, false, true, 6).map(|d| d.0), Some(20), "finders that stopped are not waited for");
    }

    #[test]
    fn makeup_stays_on_a_moving_face() {
        let still = demo::frame(1);
        let frames: Vec<Arc<Frame>> = (1..=75).map(|seq| Arc::new(pushed(&still, seq))).collect();
        for cutout in [false, true] {
            let shared = Arc::new(Shared::default());
            let needs = Needs { background: cutout, outline: false, exact: true };
            shared.need(needs);
            let ((faces, face_inbox), (cutter, cut_inbox)) = (sync_channel(1), sync_channel(1));
            let (one, two) = (shared.clone(), shared.clone());
            let threads = [
                std::thread::spawn(move || track_faces(&one, &face_inbox)),
                std::thread::spawn(move || cut_out(&two, &cut_inbox)),
            ];
            let (mut last, mut off) = (0, Vec::new());
            // The models take a moment to load.
            let (began, mut next) = (Instant::now(), 0);
            while next < frames.len() {
                if began.elapsed() > Duration::from_millis(1200) + Duration::from_millis(33) * next as u32 {
                    let _ = faces.try_send(frames[next].clone());
                    if cutout && next % 2 == 0 {
                        let _ = cutter.try_send(frames[next].clone());
                    }
                    shared.arrived(frames[next].clone());
                    next += 1;
                }
                std::thread::sleep(Duration::from_millis(2));
                if !shared.tick.swap(false, Ordering::Relaxed) {
                    continue;
                }
                let Some(Ready { frame, seen, .. }) = shared.newest(needs, last) else { continue };
                last = frame.seq;
                if next > 15
                    && let Some(map) = seen.and_then(|s| s.map)
                {
                    // The bridge of the nose, which is in the middle of the drawn face.
                    off.push((map[168][0] * 1280.0 - 640.0 - push(frame.seq) as f32).abs());
                }
            }
            drop((faces, cutter));
            threads.into_iter().for_each(|t| t.join().unwrap());
            off.sort_by(f32::total_cmp);
            let (usual, worst) = (off[off.len() / 2], off[off.len() * 95 / 100]);
            println!("cutout {cutout}: {} pictures, off by {usual:.1} px, worst {worst:.1}", off.len());
            assert!(off.len() > 45 && worst < 8.0, "makeup is {worst} px off the face");
        }
    }
}
