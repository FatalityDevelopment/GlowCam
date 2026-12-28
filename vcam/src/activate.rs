//! What Windows creates first. It carries settings, and makes the camera when asked.

use crate::Alive;
use crate::source::Source;
use std::ffi::c_void;
use windows::Win32::Foundation::{E_NOTIMPL, E_POINTER};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{BOOL, GUID, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement};

#[implement(IMFActivate)]
pub struct Activate {
    settings: IMFAttributes,
    _alive: Alive,
}

// SAFETY: Media Foundation's objects may be used from any thread, and the rest is locked or atomic.
unsafe impl Send for Activate {}
unsafe impl Sync for Activate {}

impl Activate {
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> Result<IMFActivate> {
        let mut settings = None;
        unsafe { MFCreateAttributes(&mut settings, 4)? };
        let settings = settings.ok_or(E_POINTER)?;
        unsafe {
            settings.SetUINT32(&MF_VIRTUALCAMERA_PROVIDE_ASSOCIATED_CAMERA_SOURCES, 1)?;
            settings.SetGUID(&MFT_TRANSFORM_CLSID_Attribute, &GUID::from_u128(glowcam_link::CLSID))?;
        }
        Ok(Self { settings, _alive: Alive::new() }.into())
    }
}

impl IMFActivate_Impl for Activate_Impl {
    fn ActivateObject(&self, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
        if object.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *object = std::ptr::null_mut() };
        let source = Source::create(&self.settings)?;
        unsafe { source.query(iid, object).ok() }
    }

    fn ShutdownObject(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn DetachObject(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

/// Everything about settings is passed on to Windows' own store. These go through the raw table so
/// that every pointer and error comes back exactly as Windows gave it.
macro_rules! pass_on {
    ($self:ident . $name:ident ( $($arg:expr),* )) => {{
        let s = &$self.settings;
        unsafe { (Interface::vtable(s).$name)(Interface::as_raw(s), $($arg),*).ok() }
    }};
}

impl IMFAttributes_Impl for Activate_Impl {
    fn GetItem(&self, key: *const GUID, value: *mut PROPVARIANT) -> Result<()> {
        pass_on!(self.GetItem(key, value.cast()))
    }
    fn GetItemType(&self, key: *const GUID) -> Result<MF_ATTRIBUTE_TYPE> {
        unsafe { self.settings.GetItemType(key) }
    }
    fn CompareItem(&self, key: *const GUID, value: *const PROPVARIANT) -> Result<BOOL> {
        unsafe { self.settings.CompareItem(key, value) }
    }
    fn Compare(&self, theirs: Ref<IMFAttributes>, how: MF_ATTRIBUTES_MATCH_TYPE) -> Result<BOOL> {
        unsafe { self.settings.Compare(theirs.as_ref(), how) }
    }
    fn GetUINT32(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.settings.GetUINT32(key) }
    }
    fn GetUINT64(&self, key: *const GUID) -> Result<u64> {
        unsafe { self.settings.GetUINT64(key) }
    }
    fn GetDouble(&self, key: *const GUID) -> Result<f64> {
        unsafe { self.settings.GetDouble(key) }
    }
    fn GetGUID(&self, key: *const GUID) -> Result<GUID> {
        unsafe { self.settings.GetGUID(key) }
    }
    fn GetStringLength(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.settings.GetStringLength(key) }
    }
    fn GetString(&self, key: *const GUID, text: PWSTR, size: u32, length: *mut u32) -> Result<()> {
        pass_on!(self.GetString(key, text, size, length))
    }
    fn GetAllocatedString(&self, key: *const GUID, text: *mut PWSTR, length: *mut u32) -> Result<()> {
        pass_on!(self.GetAllocatedString(key, text, length))
    }
    fn GetBlobSize(&self, key: *const GUID) -> Result<u32> {
        unsafe { self.settings.GetBlobSize(key) }
    }
    fn GetBlob(&self, key: *const GUID, bytes: *mut u8, size: u32, length: *mut u32) -> Result<()> {
        pass_on!(self.GetBlob(key, bytes, size, length))
    }
    fn GetAllocatedBlob(&self, key: *const GUID, bytes: *mut *mut u8, size: *mut u32) -> Result<()> {
        pass_on!(self.GetAllocatedBlob(key, bytes, size))
    }
    fn GetUnknown(&self, key: *const GUID, iid: *const GUID, object: *mut *mut c_void) -> Result<()> {
        pass_on!(self.GetUnknown(key, iid, object))
    }
    fn SetItem(&self, key: *const GUID, value: *const PROPVARIANT) -> Result<()> {
        unsafe { self.settings.SetItem(key, value) }
    }
    fn DeleteItem(&self, key: *const GUID) -> Result<()> {
        unsafe { self.settings.DeleteItem(key) }
    }
    fn DeleteAllItems(&self) -> Result<()> {
        unsafe { self.settings.DeleteAllItems() }
    }
    fn SetUINT32(&self, key: *const GUID, value: u32) -> Result<()> {
        unsafe { self.settings.SetUINT32(key, value) }
    }
    fn SetUINT64(&self, key: *const GUID, value: u64) -> Result<()> {
        unsafe { self.settings.SetUINT64(key, value) }
    }
    fn SetDouble(&self, key: *const GUID, value: f64) -> Result<()> {
        unsafe { self.settings.SetDouble(key, value) }
    }
    fn SetGUID(&self, key: *const GUID, value: *const GUID) -> Result<()> {
        unsafe { self.settings.SetGUID(key, value) }
    }
    fn SetString(&self, key: *const GUID, value: &PCWSTR) -> Result<()> {
        unsafe { self.settings.SetString(key, *value) }
    }
    fn SetBlob(&self, key: *const GUID, bytes: *const u8, size: u32) -> Result<()> {
        pass_on!(self.SetBlob(key, bytes, size))
    }
    fn SetUnknown(&self, key: *const GUID, object: Ref<IUnknown>) -> Result<()> {
        unsafe { self.settings.SetUnknown(key, object.as_ref()) }
    }
    fn LockStore(&self) -> Result<()> {
        unsafe { self.settings.LockStore() }
    }
    fn UnlockStore(&self) -> Result<()> {
        unsafe { self.settings.UnlockStore() }
    }
    fn GetCount(&self) -> Result<u32> {
        unsafe { self.settings.GetCount() }
    }
    fn GetItemByIndex(&self, index: u32, key: *mut GUID, value: *mut PROPVARIANT) -> Result<()> {
        pass_on!(self.GetItemByIndex(index, key, value.cast()))
    }
    fn CopyAllItems(&self, to: Ref<IMFAttributes>) -> Result<()> {
        unsafe { self.settings.CopyAllItems(to.as_ref()) }
    }
}
