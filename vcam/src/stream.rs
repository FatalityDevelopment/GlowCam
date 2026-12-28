//! The stream of pictures. Each request is answered from a thread of its own, at 30 a second.

use crate::Alive;
use glowcam_link::{HEIGHT, Link, NAME, SIZE, WIDTH};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_INVALIDARG, E_POINTER};
use windows::Win32::Media::KernelStreaming::PINNAME_VIDEO_CAPTURE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

const FRAME: Duration = Duration::from_nanos(33_333_333);
/// Pictures may come a little early, as cameras are never perfectly even, but no faster than this.
const EARLY: Duration = Duration::from_millis(5);

/// Media Foundation's objects may be used from any thread; the bindings just do not say so.
struct AnyThread<T>(T);
unsafe impl<T> Send for AnyThread<T> {}
unsafe impl<T> Sync for AnyThread<T> {}

struct Shared {
    events: AnyThread<IMFMediaEventQueue>,
    running: AtomicBool,
}

type Token = AnyThread<Option<IUnknown>>;

#[implement(IMFMediaStream2)]
pub struct Stream {
    pub descriptor: IMFStreamDescriptor,
    pub settings: IMFAttributes,
    shared: Arc<Shared>,
    source: Mutex<Option<IMFMediaSource>>,
    requests: Mutex<Option<Sender<Token>>>,
    state: AtomicI32,
    _alive: Alive,
}

fn picture_type() -> Result<IMFMediaType> {
    let pair = |a: u32, b: u32| (u64::from(a) << 32) | u64::from(b);
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(WIDTH, HEIGHT))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        t.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
        t.SetUINT32(&MF_MT_SAMPLE_SIZE, SIZE as u32)?;
        t.SetUINT32(&MF_MT_DEFAULT_STRIDE, WIDTH)?;
        t.SetUINT32(&MF_MT_AVG_BITRATE, SIZE as u32 * 8 * 30)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

// SAFETY: Media Foundation's objects may be used from any thread, and the rest is locked or atomic.
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

impl Stream {
    pub fn new() -> Result<Self> {
        let kind = picture_type()?;
        let mut settings = None;
        unsafe { MFCreateAttributes(&mut settings, 4)? };
        let settings = settings.ok_or(E_POINTER)?;
        unsafe {
            settings.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            settings.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, 0)?;
            settings.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            settings.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
            let descriptor = MFCreateStreamDescriptor(0, &[Some(kind.clone())])?;
            descriptor.GetMediaTypeHandler()?.SetCurrentMediaType(&kind)?;
            Ok(Self {
                descriptor,
                settings,
                shared: Arc::new(Shared {
                    events: AnyThread(MFCreateEventQueue()?),
                    running: AtomicBool::new(false),
                }),
                source: Mutex::new(None),
                requests: Mutex::new(None),
                state: AtomicI32::new(MF_STREAM_STATE_STOPPED.0),
                _alive: Alive::new(),
            })
        }
    }

    pub fn belongs_to(&self, source: &IMFMediaSource) {
        *lock(&self.source) = Some(source.clone());
    }

    pub fn start(&self, time: &PROPVARIANT) -> Result<()> {
        let (send, inbox) = channel();
        self.shared.running.store(true, Ordering::Release);
        self.state.store(MF_STREAM_STATE_RUNNING.0, Ordering::Release);
        let shared = self.shared.clone();
        std::thread::spawn(move || answer(&shared, &inbox));
        *lock(&self.requests) = Some(send);
        self.tell(MEStreamStarted, time)
    }

    pub fn stop(&self) -> Result<()> {
        self.halt();
        self.tell(MEStreamStopped, &PROPVARIANT::from(unsafe { MFGetSystemTime() }))
    }

    fn halt(&self) {
        self.shared.running.store(false, Ordering::Release);
        self.state.store(MF_STREAM_STATE_STOPPED.0, Ordering::Release);
        // The thread ends when this sender is gone.
        lock(&self.requests).take();
    }

    pub fn shutdown(&self) {
        self.halt();
        // The camera and the stream point at each other; this is what lets both go.
        lock(&self.source).take();
        let _ = unsafe { self.shared.events.0.Shutdown() };
    }

    fn tell(&self, kind: MF_EVENT_TYPE, value: &PROPVARIANT) -> Result<()> {
        unsafe { self.shared.events.0.QueueEventParamVar(kind.0 as u32, &GUID::zeroed(), HRESULT(0), value) }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Dark grey, shown when GlowCam is closed or has stopped. A frozen face would look like a live one.
fn blank(picture: &mut [u8]) {
    let (light, colour) = picture.split_at_mut((WIDTH * HEIGHT) as usize);
    light.fill(40);
    colour.fill(128);
}

fn answer(shared: &Shared, inbox: &Receiver<Token>) {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let link = Link::create(NAME).ok();
    let mut picture = vec![0; SIZE];
    blank(&mut picture);
    let (mut seq, mut due) = (0, Instant::now());
    while let Ok(token) = inbox.recv() {
        let mut fresh = false;
        // Wait for the next picture, but never longer than one frame.
        loop {
            if let Some(link) = &link {
                link.still_reading();
            }
            let left = due.saturating_duration_since(Instant::now());
            if left <= EARLY {
                if let Some(new) = link.as_ref().and_then(|l| l.read(seq, &mut picture)) {
                    (seq, fresh) = (new, true);
                }
            }
            if fresh || left.is_zero() || !shared.running.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(2)));
        }
        // Counted from when this one was due, so being early or late does not add up.
        due = (due + FRAME).max(Instant::now() + FRAME - EARLY);
        if !shared.running.load(Ordering::Acquire) {
            break;
        }
        if !link.as_ref().is_some_and(Link::has_writer) {
            blank(&mut picture);
        }
        let sent = sample(&picture, token.0.as_ref()).and_then(|s| unsafe {
            shared.events.0.QueueEventParamUnk(MEMediaSample.0 as u32, &GUID::zeroed(), HRESULT(0), &s)
        });
        if sent.is_err() {
            break;
        }
    }
    drop(link);
    if com {
        unsafe { CoUninitialize() };
    }
}

fn sample(picture: &[u8], token: Option<&IUnknown>) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreate2DMediaBuffer(WIDTH, HEIGHT, MFVideoFormat_NV12.data1, false)?;
        let flat: IMF2DBuffer = buffer.cast()?;
        let (mut to, mut pitch) = (std::ptr::null_mut(), 0);
        flat.Lock2D(&mut to, &mut pitch)?;
        for (row, line) in picture.chunks_exact(WIDTH as usize).enumerate() {
            std::ptr::copy_nonoverlapping(line.as_ptr(), to.offset(row as isize * pitch as isize), line.len());
        }
        flat.Unlock2D()?;
        buffer.SetCurrentLength(flat.GetContiguousLength()?)?;

        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(MFGetSystemTime())?;
        sample.SetSampleDuration(333_333)?;
        if let Some(token) = token {
            sample.SetUnknown(&MFSampleExtension_Token, token)?;
        }
        Ok(sample)
    }
}

impl IMFMediaEventGenerator_Impl for Stream_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        unsafe { self.shared.events.0.GetEvent(flags.0) }
    }
    fn BeginGetEvent(&self, callback: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        unsafe { self.shared.events.0.BeginGetEvent(callback.as_ref(), state.as_ref()) }
    }
    fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.shared.events.0.EndGetEvent(result.as_ref()) }
    }
    fn QueueEvent(&self, kind: u32, extra: *const GUID, status: HRESULT, value: *const PROPVARIANT) -> Result<()> {
        unsafe { self.shared.events.0.QueueEventParamVar(kind, extra, status, value) }
    }
}

impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        lock(&self.source).clone().ok_or(MF_E_SHUTDOWN.into())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        Ok(self.descriptor.clone())
    }

    fn RequestSample(&self, token: Ref<IUnknown>) -> Result<()> {
        let requests = lock(&self.requests);
        let Some(requests) = requests.as_ref() else {
            return Err(MF_E_INVALIDREQUEST.into());
        };
        requests.send(AnyThread(token.cloned())).map_err(|_| MF_E_INVALIDREQUEST.into())
    }
}

impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, state: MF_STREAM_STATE) -> Result<()> {
        match state {
            MF_STREAM_STATE_STOPPED if self.shared.running.load(Ordering::Acquire) => self.stop(),
            MF_STREAM_STATE_RUNNING if !self.shared.running.load(Ordering::Acquire) => {
                self.start(&PROPVARIANT::from(unsafe { MFGetSystemTime() }))
            }
            MF_STREAM_STATE_STOPPED | MF_STREAM_STATE_RUNNING => Ok(()),
            MF_STREAM_STATE_PAUSED => Err(MF_E_INVALID_STATE_TRANSITION.into()),
            _ => Err(E_INVALIDARG.into()),
        }
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(MF_STREAM_STATE(self.state.load(Ordering::Acquire)))
    }
}
