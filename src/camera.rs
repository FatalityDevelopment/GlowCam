//! Webcam capture, camera controls and face tracking through Windows' own media APIs.
//! Nothing here saves or sends a frame.

use crate::face::{self, FaceBox, Sighting};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Imaging::{BitmapBufferAccessMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Capture::Frames::{
    MediaFrameReader, MediaFrameReaderAcquisitionMode, MediaFrameReaderStartStatus, MediaFrameSource,
    MediaFrameSourceKind,
};
use windows::Media::Capture::{
    MediaCapture, MediaCaptureInitializationSettings, MediaCaptureMemoryPreference, StreamingCaptureMode,
};
use windows::Media::Devices::{MediaDeviceControl, VideoDeviceController};
use windows::Media::FaceAnalysis::FaceTracker;
use windows::Media::VideoFrame;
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
    /// Facts for the self-test: formats offered, the one chosen, and tracker errors.
    pub notes: Mutex<Vec<String>>,
    pub tracker_broken: AtomicBool,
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
    pub fn open(on_frame: impl Fn() + Send + 'static) -> Self {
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

fn run(shared: &Arc<Shared>, inbox: &Receiver<Command>, on_frame: &dyn Fn()) -> Result<()> {
    let settings = MediaCaptureInitializationSettings::new()?;
    settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
    settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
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

    let result = pump(shared, inbox, on_frame, &reader, &ready, &device, &face_tx);

    drop(face_tx);
    let _ = faces.join();
    let _ = reader.RemoveFrameArrived(token);
    if let Ok(stop) = reader.StopAsync() {
        let _ = stop.join();
    }
    let _ = capture.Close();
    result
}

fn pump(
    shared: &Shared,
    inbox: &Receiver<Command>,
    on_frame: &dyn Fn(),
    reader: &MediaFrameReader,
    ready: &Receiver<()>,
    device: &VideoDeviceController,
    faces: &SyncSender<Arc<Frame>>,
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
        let _ = faces.try_send(frame);
        on_frame();
    }
    Ok(())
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
    with_pixels(bitmap, BitmapBufferAccessMode::Read, |bytes, start, stride| {
        let (w, h) = (bitmap.PixelWidth()? as usize, bitmap.PixelHeight()? as usize);
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            data.extend_from_slice(&bytes[start + y * stride..][..w * 4]);
        }
        Ok(Frame { width: w as u32, height: h as u32, data, seq })
    })
}

/// Lends out the bitmap's memory with the offset of its first row and the length of a row.
fn with_pixels<T>(
    bitmap: &SoftwareBitmap,
    mode: BitmapBufferAccessMode,
    work: impl FnOnce(&mut [u8], usize, usize) -> Result<T>,
) -> Result<T> {
    let buffer = bitmap.LockBuffer(mode)?;
    let plane = buffer.GetPlaneDescription(0)?;
    let reference = buffer.CreateReference()?;
    let result = {
        let access: IMemoryBufferByteAccess = reference.cast()?;
        let (mut ptr, mut len) = (std::ptr::null_mut(), 0);
        unsafe { access.GetBuffer(&mut ptr, &mut len)? };
        // SAFETY: Windows keeps this memory valid until `reference` is closed, after the last use.
        let bytes = unsafe { std::slice::from_raw_parts_mut(ptr, len as usize) };
        work(bytes, plane.StartIndex as usize, plane.Stride as usize)
    };
    reference.Close()?;
    buffer.Close()?;
    result
}

fn track_faces(shared: &Shared, inbox: &Receiver<Arc<Frame>>) {
    let tracker = match FaceTracker::CreateAsync().and_then(|t| t.join()) {
        Ok(tracker) => tracker,
        Err(e) => {
            shared.tracker_broken.store(true, Ordering::Relaxed);
            return shared.note(format!("face tracker would not start: {e}"));
        }
    };
    let mut failed = false;
    while let Ok(frame) = inbox.recv() {
        let found = match largest_face(&tracker, &frame) {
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
        shared.face_checks.fetch_add(1, Ordering::Relaxed);
        if found.is_some() {
            shared.faces_found.fetch_add(1, Ordering::Relaxed);
        }
        *shared.sighting.lock().unwrap() = found.map(|b| Sighting {
            face: b.normalised(frame.width, frame.height),
            skin: face::skin_tone(&frame.data, frame.width, frame.height, b),
        });
    }
}

/// The tracker gets its own half-size grey picture: it is quicker, and it crashes on some bitmaps
/// that come straight from the camera.
fn largest_face(tracker: &FaceTracker, frame: &Frame) -> Result<Option<FaceBox>> {
    let (w, h) = (frame.width as usize / 2, frame.height as usize / 2);
    let grey = SoftwareBitmap::Create(BitmapPixelFormat::Gray8, w as i32, h as i32)?;
    with_pixels(&grey, BitmapBufferAccessMode::Write, |bytes, start, stride| {
        for y in 0..h {
            let row = &frame.data[y * 2 * frame.width as usize * 4..];
            for (out, px) in bytes[start + y * stride..][..w].iter_mut().zip(row.chunks_exact(8)) {
                let [b, g, r] = [px[0], px[1], px[2]].map(u32::from);
                *out = ((b * 29 + g * 150 + r * 77) >> 8) as u8;
            }
        }
        Ok(())
    })?;
    let video = VideoFrame::CreateWithSoftwareBitmap(&grey)?;
    let mut best: Option<FaceBox> = None;
    for found in tracker.ProcessNextFrameAsync(&video)?.join()? {
        let b = found.FaceBox()?;
        let [x, y, w, h] = [b.X, b.Y, b.Width, b.Height].map(|v| v as f32 * 2.0);
        if best.is_none_or(|old| w * h > old.w * old.h) {
            best = Some(FaceBox { x, y, w, h });
        }
    }
    Ok(best)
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
