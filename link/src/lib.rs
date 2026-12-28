//! The memory shared by GlowCam and its virtual camera. The camera runs inside a Windows service,
//! so the finished pictures have to cross from one process to the other.
//!
//! The camera side creates the memory when an app starts using the camera. GlowCam only opens it,
//! so nothing is sent while nobody is watching. It is never written to disk.

use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::core::{HSTRING, Result, w};

pub const CLSID: u128 = 0x7f0c2a5e_93d1_4b86_a4f7_2d61c09be8a3;
/// Goes up when the camera file changes in a way that needs setting up again.
pub const VERSION: u32 = 1;
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// One NV12 picture: full-size brightness, then quarter-size colour.
pub const SIZE: usize = (WIDTH * HEIGHT * 3 / 2) as usize;

const HEADER: usize = 64;
const SLOTS: u64 = 3;
/// After this long without a picture, or without a reader, the other side counts as gone.
const GONE_MS: u64 = 1500;

/// The first bytes of the memory. Zero means "never".
#[repr(C)]
struct Header {
    seq: AtomicU64,
    wrote: AtomicU64,
    read: AtomicU64,
}

pub struct Link {
    handle: HANDLE,
    base: *mut u8,
}

// SAFETY: the memory is only reached through atomics and the copies below.
unsafe impl Send for Link {}
unsafe impl Sync for Link {}

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

fn names(name: &str) -> [HSTRING; 2] {
    // A service may create machine-wide names. An ordinary program, such as a test, may not.
    [format!("Global\\{name}").into(), format!("Local\\{name}").into()]
}

pub const NAME: &str = "GlowCam-Pictures-1";

impl Link {
    /// The camera's side.
    pub fn create(name: &str) -> Result<Self> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // The system, the camera service and whoever is signed in at this PC. Nobody else.
        let who = w!("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GRGW;;;IU)");
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(who, 1, &mut descriptor, None)? };
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let size = (HEADER + SIZE * SLOTS as usize) as u32;
        let mut made = Err(windows::core::Error::empty());
        for name in names(name) {
            made = unsafe {
                CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&security), PAGE_READWRITE, 0, size, &name)
            };
            if made.is_ok() {
                break;
            }
        }
        unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
        Self::map(made?)
    }

    /// GlowCam's side. Fails while no app is using the camera.
    pub fn open(name: &str) -> Result<Self> {
        let [global, local] = names(name);
        let access = (FILE_MAP_READ | FILE_MAP_WRITE).0;
        let handle = unsafe {
            OpenFileMappingW(access, false, &global).or_else(|_| OpenFileMappingW(access, false, &local))?
        };
        Self::map(handle)
    }

    fn map(handle: HANDLE) -> Result<Self> {
        // Asking for the full size fails if the memory is smaller, so later copies stay inside it.
        let size = HEADER + SIZE * SLOTS as usize;
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size) };
        if view.Value.is_null() {
            let e = windows::core::Error::from_thread();
            let _ = unsafe { CloseHandle(handle) };
            return Err(e);
        }
        Ok(Self { handle, base: view.Value.cast() })
    }

    fn header(&self) -> &Header {
        // SAFETY: the view is page-aligned, longer than the header, and lives as long as self.
        unsafe { &*self.base.cast() }
    }

    fn slot(&self, seq: u64) -> *mut u8 {
        // SAFETY: the remainder keeps this inside the mapped size, whatever seq says.
        unsafe { self.base.add(HEADER + (seq % SLOTS) as usize * SIZE) }
    }

    /// Puts a picture in the next slot, then announces it.
    pub fn write(&self, nv12: &[u8]) {
        assert_eq!(nv12.len(), SIZE);
        let h = self.header();
        let seq = h.seq.load(Ordering::Acquire).wrapping_add(1).max(1);
        unsafe { std::ptr::copy_nonoverlapping(nv12.as_ptr(), self.slot(seq), SIZE) };
        h.wrote.store(now(), Ordering::Release);
        h.seq.store(seq, Ordering::Release);
    }

    /// Copies the newest picture if it is not number `after`. Returns its number.
    pub fn read(&self, after: u64, out: &mut [u8]) -> Option<u64> {
        assert_eq!(out.len(), SIZE);
        let h = self.header();
        let seq = h.seq.load(Ordering::Acquire);
        if seq == 0 || seq == after {
            return None;
        }
        unsafe { std::ptr::copy_nonoverlapping(self.slot(seq), out.as_mut_ptr(), SIZE) };
        // If the writer came all the way round meanwhile, the copy may be torn.
        (h.seq.load(Ordering::Acquire).wrapping_sub(seq) < SLOTS - 1).then_some(seq)
    }

    /// GlowCam is running and sending.
    pub fn has_writer(&self) -> bool {
        now().saturating_sub(self.header().wrote.load(Ordering::Acquire)) < GONE_MS
    }

    /// The camera says it is still in use.
    pub fn still_reading(&self) {
        self.header().read.store(now(), Ordering::Release);
    }

    pub fn has_reader(&self) -> bool {
        now().saturating_sub(self.header().read.load(Ordering::Acquire)) < GONE_MS
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.base.cast() });
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_pictures_across() {
        let name = "GlowCam-Test-Pass";
        assert!(Link::open(name).is_err(), "nothing to open until the camera is in use");
        let camera = Link::create(name).unwrap();
        let app = Link::open(name).unwrap();
        let mut got = vec![0; SIZE];
        assert_eq!(camera.read(0, &mut got), None);
        assert!(!camera.has_writer() && !app.has_reader());

        for value in 1..=7_u8 {
            app.write(&vec![value; SIZE]);
            let seq = camera.read(u64::from(value) - 1, &mut got).unwrap();
            assert_eq!(seq, u64::from(value));
            assert!(got.iter().all(|v| *v == value));
            assert_eq!(camera.read(seq, &mut got), None, "the same picture is not given twice");
        }
        camera.still_reading();
        assert!(camera.has_writer() && app.has_reader());
    }

    #[test]
    fn is_gone_when_both_sides_let_go() {
        let name = "GlowCam-Test-Gone";
        let camera = Link::create(name).unwrap();
        drop(Link::open(name).unwrap());
        drop(camera);
        assert!(Link::open(name).is_err());
    }
}
