//! The camera itself, with one stream of pictures.

use crate::Alive;
use crate::stream::Stream;
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows::Win32::Foundation::{E_INVALIDARG, E_POINTER, ERROR_SET_NOT_FOUND};
use windows::Win32::Media::KernelStreaming::{IKsControl, IKsControl_Impl, KSIDENTIFIER};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{ComObject, GUID, HRESULT, IUnknown, Interface, Ref, Result, implement};

/// Windows' "legacy" camera profile, which every camera that lists profiles has to offer.
const LEGACY_PROFILE: GUID = GUID::from_u128(0xb4894d81_62b7_4eec_8740_80658c4a9d3e);

#[derive(PartialEq)]
enum State {
    Stopped { seen: bool },
    Started,
    Shutdown,
}

#[implement(IMFMediaSourceEx, IMFGetService, IKsControl)]
pub struct Source {
    events: IMFMediaEventQueue,
    settings: IMFAttributes,
    stream: ComObject<Stream>,
    state: Mutex<State>,
    _alive: Alive,
}

// SAFETY: Media Foundation's objects may be used from any thread, and the rest is locked or atomic.
unsafe impl Send for Source {}
unsafe impl Sync for Source {}

impl Source {
    pub fn create(given: &IMFAttributes) -> Result<IMFMediaSource> {
        let mut settings = None;
        unsafe { MFCreateAttributes(&mut settings, 8)? };
        let settings = settings.ok_or(E_POINTER)?;
        unsafe {
            given.CopyAllItems(&settings)?;
            let profiles = MFCreateSensorProfileCollection()?;
            let profile = MFCreateSensorProfile(&LEGACY_PROFILE, 0, None)?;
            profile.AddProfileFilter(0, windows::core::w!("((RES==;FRT<=30,1;SUT==))"))?;
            profiles.AddProfile(&profile)?;
            settings.SetUnknown(&MF_DEVICEMFT_SENSORPROFILE_COLLECTION, &profiles)?;
        }
        let stream = ComObject::new(Stream::new()?);
        let source = Self {
            events: unsafe { MFCreateEventQueue()? },
            settings,
            stream: stream.clone(),
            state: Mutex::new(State::Stopped { seen: false }),
            _alive: Alive::new(),
        };
        let source: IMFMediaSourceEx = source.into();
        let source: IMFMediaSource = source.cast()?;
        stream.belongs_to(&source);
        Ok(source)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self) -> Result<MutexGuard<'_, State>> {
        let state = self.state();
        if *state == State::Shutdown { Err(MF_E_SHUTDOWN.into()) } else { Ok(state) }
    }
}

impl IMFMediaEventGenerator_Impl for Source_Impl {
    fn GetEvent(&self, flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS) -> Result<IMFMediaEvent> {
        // This can wait for a long time, so nothing may be locked here.
        unsafe { self.events.GetEvent(flags.0) }
    }
    fn BeginGetEvent(&self, callback: Ref<IMFAsyncCallback>, state: Ref<IUnknown>) -> Result<()> {
        unsafe { self.events.BeginGetEvent(callback.as_ref(), state.as_ref()) }
    }
    fn EndGetEvent(&self, result: Ref<IMFAsyncResult>) -> Result<IMFMediaEvent> {
        unsafe { self.events.EndGetEvent(result.as_ref()) }
    }
    fn QueueEvent(&self, kind: u32, extra: *const GUID, status: HRESULT, value: *const PROPVARIANT) -> Result<()> {
        unsafe { self.events.QueueEventParamVar(kind, extra, status, value) }
    }
}

impl IMFMediaSource_Impl for Source_Impl {
    fn GetCharacteristics(&self) -> Result<u32> {
        let _open = self.open()?;
        Ok(MFMEDIASOURCE_IS_LIVE.0 as u32)
    }

    fn CreatePresentationDescriptor(&self) -> Result<IMFPresentationDescriptor> {
        let _open = self.open()?;
        unsafe {
            let all = MFCreatePresentationDescriptor(Some(&[Some(self.stream.descriptor.clone())]))?;
            all.SelectStream(0)?;
            Ok(all)
        }
    }

    fn Start(
        &self,
        choice: Ref<IMFPresentationDescriptor>,
        format: *const GUID,
        position: *const PROPVARIANT,
    ) -> Result<()> {
        let choice = choice.as_ref().ok_or(E_INVALIDARG)?;
        if position.is_null() {
            return Err(E_INVALIDARG.into());
        }
        if !format.is_null() && unsafe { *format } != GUID::zeroed() {
            return Err(MF_E_UNSUPPORTED_TIME_FORMAT.into());
        }
        let mut state = self.open()?;
        let State::Stopped { seen } = *state else {
            return Err(MF_E_INVALID_STATE_TRANSITION.into());
        };
        let (mut selected, mut descriptor) = (Default::default(), None);
        unsafe { choice.GetStreamDescriptorByIndex(0, &mut selected, &mut descriptor)? };

        let time = PROPVARIANT::from(unsafe { MFGetSystemTime() });
        let none = GUID::zeroed();
        if selected.as_bool() {
            let kind = if seen { MEUpdatedStream } else { MENewStream };
            let stream: IMFMediaStream2 = self.stream.to_interface();
            unsafe { self.events.QueueEventParamUnk(kind.0 as u32, &none, HRESULT(0), &stream)? };
            self.stream.start(&time)?;
        }
        unsafe { self.events.QueueEventParamVar(MESourceStarted.0 as u32, &none, HRESULT(0), &time)? };
        *state = State::Started;
        Ok(())
    }

    fn Stop(&self) -> Result<()> {
        let mut state = self.open()?;
        if *state != State::Started {
            return Err(MF_E_INVALID_STATE_TRANSITION.into());
        }
        *state = State::Stopped { seen: true };
        self.stream.stop()?;
        let time = PROPVARIANT::from(unsafe { MFGetSystemTime() });
        unsafe { self.events.QueueEventParamVar(MESourceStopped.0 as u32, &GUID::zeroed(), HRESULT(0), &time) }
    }

    fn Pause(&self) -> Result<()> {
        let _open = self.open()?;
        Err(MF_E_INVALID_STATE_TRANSITION.into())
    }

    fn Shutdown(&self) -> Result<()> {
        let mut state = self.open()?;
        *state = State::Shutdown;
        self.stream.shutdown();
        unsafe { self.events.Shutdown() }
    }
}

impl IMFMediaSourceEx_Impl for Source_Impl {
    fn GetSourceAttributes(&self) -> Result<IMFAttributes> {
        let _open = self.open()?;
        Ok(self.settings.clone())
    }

    fn GetStreamAttributes(&self, stream: u32) -> Result<IMFAttributes> {
        let _open = self.open()?;
        if stream != 0 {
            return Err(MF_E_INVALIDSTREAMNUMBER.into());
        }
        Ok(self.stream.settings.clone())
    }

    fn SetD3DManager(&self, _: Ref<IUnknown>) -> Result<()> {
        // The pictures arrive in ordinary memory, so there is no use for a graphics device.
        Ok(())
    }
}

impl IMFGetService_Impl for Source_Impl {
    fn GetService(&self, _: *const GUID, _: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if object.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *object = std::ptr::null_mut() };
        Err(MF_E_UNSUPPORTED_SERVICE.into())
    }
}

/// No camera controls: those belong to the real camera, inside GlowCam.
fn no_controls() -> Result<()> {
    Err(ERROR_SET_NOT_FOUND.to_hresult().into())
}

impl IKsControl_Impl for Source_Impl {
    fn KsProperty(&self, _: *const KSIDENTIFIER, _: u32, _: *mut c_void, _: u32, _: *mut u32) -> Result<()> {
        no_controls()
    }
    fn KsMethod(&self, _: *const KSIDENTIFIER, _: u32, _: *mut c_void, _: u32, _: *mut u32) -> Result<()> {
        no_controls()
    }
    fn KsEvent(&self, _: *const KSIDENTIFIER, _: u32, _: *mut c_void, _: u32, _: *mut u32) -> Result<()> {
        no_controls()
    }
}
