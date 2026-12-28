//! Webcam capture and camera controls through Windows' own media APIs, plus the face thread.
//! Nothing here saves or sends a frame.

use crate::detect::Detector;
use crate::face::Sighting;
use crate::segment::{self, Segmenter};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Devices::Enumeration::{DeviceClass, DeviceInformation};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Imaging::{BitmapBufferAccessMode, SoftwareBitmap};
use windows::Media::Capture::Frames::{
    MediaFrameReader, MediaFrameReaderAcquisitionMode, MediaFrameReaderStartStatus, MediaFrameSource,
    MediaFrameSourceKind,
};
use windows::Media::Capture::{
    MediaCapture, MediaCaptureInitializationSettings, MediaCaptureMemoryPreference, StreamingCaptureMode,
};
use windows::Media::Devices::{MediaDeviceControl, VideoDeviceController};
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::core::{HSTRING, Interface, Result};

const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;

/// One picture, tightly packed BGRA.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub seq: u64,
}

impl Frame {
    /// A smaller copy, averaged so nothing is skipped, as separate B, G and R pictures of 0..255.
    /// It starts at `from` in the frame, and `scale` frame pixels go into one, across and down.
    /// Anything past the edge of the frame is black.
    pub fn shrink(&self, width: usize, height: usize, from: (f32, f32), scale: (f32, f32)) -> Vec<f32> {
        let (fw, fh) = (self.width as usize, self.height as usize);
        let mut out = vec![0.0; 3 * width * height];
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
                let mut sum = [0_u32; 3];
                for row in y0..y1 {
                    for px in self.data[(row * fw + x0) * 4..(row * fw + x1) * 4].chunks_exact(4) {
                        for (total, v) in sum.iter_mut().zip(px) {
                            *total += u32::from(*v);
                        }
                    }
                }
                let count = ((y1 - y0) * (x1 - x0)) as f32;
                for (channel, total) in sum.into_iter().enumerate() {
                    out[(channel * height + y) * width + x] = total as f32 / count;
                }
            }
        }
        out
    }
}

/// A frame with the outline of the person in that very frame, so the two never drift apart.
#[derive(Clone)]
pub struct Cutout {
    pub frame: Arc<Frame>,
    pub mask: Arc<(u32, u32, Vec<u8>)>,
}

/// Exposure is in powers of two of a second: this is 1/32 s, the longest that still gives 30 fps.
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

pub enum Command {
    Value(&'static str, f64),
    Auto(&'static str, bool),
    Reset,
}

#[derive(Default)]
pub struct Shared {
    pub frame: Mutex<Option<Arc<Frame>>>,
    pub sighting: Mutex<Option<Sighting>>,
    pub controls: Mutex<Vec<Control>>,
    pub status: Mutex<String>,
    pub frames: AtomicU64,
    pub face_checks: AtomicU64,
    pub faces_found: AtomicU64,
    pub face_micros: AtomicU64,
    /// Facts for the self-test: formats offered, the one chosen, and tracker errors.
    pub notes: Mutex<Vec<String>>,
    pub tracker_broken: AtomicBool,
    /// Outlines are only worked out while a background is chosen.
    pub want_cutout: AtomicBool,
    pub cutout: Mutex<Option<Cutout>>,
    pub cutouts: AtomicU64,
    pub cutout_micros: AtomicU64,
    pub cutout_broken: AtomicBool,
    stop: AtomicBool,
}

impl Shared {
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
    /// Opens the first colour camera. `on_frame` runs whenever there is something new to draw.
    pub fn open(on_frame: impl Fn() + Send + Sync + 'static) -> Self {
        let on_frame: Arc<dyn Fn() + Send + Sync> = Arc::new(on_frame);
        let shared = Arc::new(Shared::default());
        *shared.status.lock().unwrap() = "Starting the camera…".into();
        let (commands, inbox) = channel();
        let state = shared.clone();
        let thread = std::thread::spawn(move || {
            if let Err(e) = run(&state, &inbox, &on_frame) {
                *state.status.lock().unwrap() = explain(&e);
                on_frame();
            }
        });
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

fn run(shared: &Arc<Shared>, inbox: &Receiver<Command>, on_frame: &Arc<dyn Fn() + Send + Sync>) -> Result<()> {
    let settings = MediaCaptureInitializationSettings::new()?;
    settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
    settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
    let Some(id) = real_camera()? else {
        *shared.status.lock().unwrap() = "No camera was found.".into();
        on_frame();
        return Ok(());
    };
    settings.SetVideoDeviceId(&id)?;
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
        *shared.status.lock().unwrap() =
            "The camera would not start. Another app may be using it.".into();
        on_frame();
        return Ok(());
    }

    let (face_tx, face_rx) = sync_channel(1);
    let face_state = shared.clone();
    let faces = std::thread::spawn(move || track_faces(&face_state, &face_rx));

    let (cut_tx, cut_rx) = sync_channel(1);
    let (cut_state, cut_done) = (shared.clone(), on_frame.clone());
    let cutter = std::thread::spawn(move || cut_out(&cut_state, &cut_rx, &*cut_done));

    let result = pump(shared, inbox, &**on_frame, &reader, &ready, &device, &face_tx, &cut_tx);

    drop((face_tx, cut_tx));
    let _ = faces.join();
    let _ = cutter.join();
    let _ = reader.RemoveFrameArrived(token);
    if let Ok(stop) = reader.StopAsync() {
        let _ = stop.join();
    }
    let _ = capture.Close();
    result
}

#[allow(clippy::too_many_arguments)]
fn pump(
    shared: &Shared,
    inbox: &Receiver<Command>,
    on_frame: &dyn Fn(),
    reader: &MediaFrameReader,
    ready: &Receiver<()>,
    device: &VideoDeviceController,
    faces: &SyncSender<Arc<Frame>>,
    cutter: &SyncSender<Arc<Frame>>,
) -> Result<()> {
    let mut last = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        let mut changed = false;
        for command in inbox.try_iter() {
            changed = true;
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
        let Ok(bitmap) = reader
            .TryAcquireLatestFrame()
            .and_then(|f| f.VideoMediaFrame())
            .and_then(|v| v.SoftwareBitmap())
        else {
            continue;
        };
        let seq = shared.frames.fetch_add(1, Ordering::Relaxed) + 1;
        let frame = Arc::new(copy(&bitmap, seq)?);
        *shared.frame.lock().unwrap() = Some(frame.clone());
        shared.status.lock().unwrap().clear();
        last = Instant::now();
        // The tracker takes the newest frame when it is free; it never holds up the picture.
        let _ = faces.try_send(frame.clone());
        if shared.want_cutout.load(Ordering::Relaxed) {
            let _ = cutter.try_send(frame);
        } else {
            shared.cutout.lock().unwrap().take();
        }
        on_frame();
    }
    Ok(())
}

/// The first camera that is not our own virtual one, which would only show GlowCam to itself.
fn real_camera() -> Result<Option<HSTRING>> {
    for device in DeviceInformation::FindAllAsyncDeviceClass(DeviceClass::VideoCapture)?.join()? {
        if !device.Name()?.to_string_lossy().starts_with(crate::vcam::CAMERA_NAME) {
            return Ok(Some(device.Id()?));
        }
    }
    Ok(None)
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

fn copy(bitmap: &SoftwareBitmap, seq: u64) -> Result<Frame> {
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
    Ok(Frame { width: w as u32, height: h as u32, data, seq })
}

fn track_faces(shared: &Shared, inbox: &Receiver<Arc<Frame>>) {
    let mut tracker = match Detector::new() {
        Ok(tracker) => tracker,
        Err(e) => {
            shared.tracker_broken.store(true, Ordering::Relaxed);
            return shared.note(format!("face tracker would not start: {e}"));
        }
    };
    let mut failed = false;
    while let Ok(frame) = inbox.recv() {
        let began = Instant::now();
        let found = match tracker.track(&frame) {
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
        *shared.sighting.lock().unwrap() = found.map(|f| Sighting::new(&frame, f));
    }
}

fn cut_out(shared: &Shared, inbox: &Receiver<Arc<Frame>>, on_cutout: &dyn Fn()) {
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
                shared.cutouts.fetch_add(1, Ordering::Relaxed);
                let mask = Arc::new((segment::WIDTH as u32, segment::HEIGHT as u32, mask));
                *shared.cutout.lock().unwrap() = Some(Cutout { frame, mask });
                on_cutout();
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

/// Only what this camera really supports.
fn read_controls(device: &VideoDeviceController) -> Vec<Control> {
    CONTROLS.iter().filter_map(|(name, get)| read_control(name, &get(device).ok()?).ok()?).collect()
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
