//! "GlowCam" as a camera that Zoom, Discord and other apps can pick.
//!
//! Windows loads the camera from a small file that has to be registered once, with admin rights.
//! After that, GlowCam switches the camera on while it runs and it disappears when GlowCam closes.

use glowcam_link::{CLSID, Link, NAME, VERSION};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MF_VERSION, MFCreateVirtualCamera, MFSTARTUP_FULL, MFShutdown, MFStartup,
    MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime_Session,
    MFVirtualCameraType_SoftwareCameraSource,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::core::{GUID, HSTRING, PCWSTR, w};

const FILE: &str = "glowcam_vcam.dll";
/// Windows adds its own words after this in the list of cameras.
pub const CAMERA_NAME: &str = "GlowCam";
/// Windows gives a camera to one app at a time, so each app can have a GlowCam of its own.
pub const MOST: usize = 4;

/// GlowCam, GlowCam 2, GlowCam 3 and so on.
pub fn camera_name(index: usize) -> String {
    if index == 0 { CAMERA_NAME.into() } else { format!("{CAMERA_NAME} {}", index + 1) }
}

type Problem = Box<dyn std::error::Error>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Setup {
    Missing,
    /// Set up by another version of GlowCam.
    Old,
    Ready,
}

fn class() -> String {
    format!("{{{:?}}}", GUID::from_u128(CLSID))
}

fn class_key() -> String {
    format!("SOFTWARE\\Classes\\CLSID\\{}", class())
}

fn folder() -> Result<PathBuf, Problem> {
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)? };
    let text = unsafe { path.to_string() };
    unsafe { CoTaskMemFree(Some(path.0.cast())) };
    Ok(PathBuf::from(text?).join("GlowCam"))
}

fn shipped() -> Result<PathBuf, Problem> {
    Ok(std::env::current_exe()?.with_file_name(FILE))
}

fn read_value(under: &str, name: PCWSTR) -> Option<String> {
    let key: HSTRING = format!("{}\\{under}", class_key()).trim_end_matches('\\').into();
    let mut text = [0_u16; 512];
    let mut size = size_of_val(&text) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let length = text.iter().position(|c| *c == 0)?;
    read.is_ok().then(|| String::from_utf16_lossy(&text[..length]))
}

pub fn setup() -> Setup {
    if !read_value("InprocServer32", PCWSTR::null()).is_some_and(|path| PathBuf::from(path).exists()) {
        return Setup::Missing;
    }
    // The first version did not write its number.
    let version = read_value("", w!("Version")).unwrap_or("1".into());
    if version == VERSION.to_string() { Setup::Ready } else { Setup::Old }
}

/// Runs with admin rights: copies the camera where Windows' camera service can read it, then
/// registers it.
pub fn install() -> Result<(), Problem> {
    let from = shipped()?;
    let folder = folder()?;
    let to = folder.join(FILE);
    std::fs::create_dir_all(&folder)?;
    // A file in use cannot be overwritten, but it can be moved out of the way.
    for old in ["old-1", "old-2"].map(|end| to.with_extension(end)) {
        let _ = std::fs::remove_file(&old);
        if to.exists() && !old.exists() {
            let _ = std::fs::rename(&to, &old);
        }
    }
    std::fs::copy(&from, &to)?;

    let set = |key: &HSTRING, name: PCWSTR, value: &str| {
        let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let (data, size) = (text.as_ptr().cast(), size_of_val(&text[..]) as u32);
        unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, key, name, REG_SZ.0, Some(data), size) }.ok()
    };
    let key = class_key();
    let server: HSTRING = format!("{key}\\InprocServer32").into();
    set(&key.clone().into(), PCWSTR::null(), "GlowCam virtual camera")?;
    set(&key.into(), w!("Version"), &VERSION.to_string())?;
    set(&server, PCWSTR::null(), &to.to_string_lossy())?;
    set(&server, w!("ThreadingModel"), "Both")?;
    Ok(())
}

/// Runs with admin rights: undoes `install`.
pub fn remove() -> Result<(), Problem> {
    if read_value("InprocServer32", PCWSTR::null()).is_some() {
        unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(class_key())) }.ok()?;
    }
    let folder = folder()?;
    let file = folder.join(FILE);
    for path in [file.with_extension("old-1"), file.with_extension("old-2"), file] {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    // Only goes if it is empty, so nothing else kept there is lost.
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

/// Starts this program again with admin rights. Windows asks the person first.
fn as_admin(what: &str) -> Result<(), String> {
    let run = || -> windows::core::Result<u32> {
        let exe = HSTRING::from(std::env::current_exe().unwrap_or_default().as_os_str());
        let what = HSTRING::from(what);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(what.as_ptr()),
            ..Default::default()
        };
        unsafe {
            ShellExecuteExW(&mut info)?;
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 1;
            GetExitCodeProcess(info.hProcess, &mut code)?;
            CloseHandle(info.hProcess)?;
            Ok(code)
        }
    };
    match run() {
        Ok(0) => Ok(()),
        Ok(_) => Err("That did not work. Close any app that is using GlowCam, then try again.".into()),
        Err(_) => Err("Windows did not give permission, so nothing was changed.".into()),
    }
}

/// The camera, on for as long as this lives.
struct Running {
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(name: String, problem: Arc<Mutex<String>>) -> Self {
        let (stop, stopped) = channel::<()>();
        let thread = std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() {
                match switch_on(&name) {
                    Ok(camera) => {
                        let _ = stopped.recv();
                        let _ = camera.Remove();
                        let _ = camera.Shutdown();
                    }
                    Err(e) => *problem.lock().unwrap() = format!("{name} did not start: {e}"),
                }
                let _ = MFShutdown();
            }
            if com {
                CoUninitialize();
            }
        });
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn switch_on(name: &str) -> windows::core::Result<IMFVirtualCamera> {
    unsafe {
        // It lasts only while GlowCam runs, and only for the person who is signed in.
        let camera = MFCreateVirtualCamera(
            MFVirtualCameraType_SoftwareCameraSource,
            MFVirtualCameraLifetime_Session,
            MFVirtualCameraAccess_CurrentUser,
            &HSTRING::from(name),
            &HSTRING::from(class()),
            None,
        )?;
        camera.Start(None)?;
        Ok(camera)
    }
}

/// What the window shows and controls.
pub struct VirtualCamera {
    pub setup: Setup,
    /// Why it is not working, or empty.
    pub problem: Arc<Mutex<String>>,
    running: Vec<Running>,
    admin: Option<JoinHandle<Result<(), String>>>,
    viewer: Viewer,
}

impl VirtualCamera {
    pub fn new() -> Self {
        Self {
            setup: setup(),
            problem: Arc::default(),
            running: Vec::new(),
            admin: None,
            viewer: Viewer::default(),
        }
    }

    pub fn count(&self) -> usize {
        self.running.len()
    }

    /// Has this many cameras on. The ones that were on already are left alone, so nobody's call
    /// is interrupted by adding one.
    pub fn switch(&mut self, count: usize) {
        self.problem.lock().unwrap().clear();
        self.running.truncate(count.min(MOST));
        for i in self.running.len()..count.min(MOST) {
            self.running.push(Running::start(camera_name(i), self.problem.clone()));
        }
    }

    /// Asks Windows for permission, in the background so the picture keeps moving.
    pub fn ask_admin(&mut self, what: &'static str, done: impl Fn() + Send + 'static) {
        if self.admin.is_none() {
            self.switch(0);
            self.admin = Some(std::thread::spawn(move || {
                let result = as_admin(what);
                done();
                result
            }));
        }
    }

    pub fn is_asking(&self) -> bool {
        self.admin.is_some()
    }

    /// Picks up the answer to `ask_admin`.
    pub fn tick(&mut self, count: usize) {
        if self.admin.as_ref().is_some_and(|t| t.is_finished()) {
            let result = self.admin.take().unwrap().join().unwrap_or_else(|_| Err("Setup stopped.".into()));
            self.setup = setup();
            self.switch(if result.is_ok() && self.setup == Setup::Ready { count } else { 0 });
            if let Err(e) = result {
                *self.problem.lock().unwrap() = e;
            }
        }
    }

    /// Whether an app is using one of the cameras.
    pub fn is_watched(&mut self) -> bool {
        self.viewer.find().is_some()
    }
}

/// Notices when an app starts using a camera. All of them read the same pictures.
#[derive(Default)]
pub struct Viewer {
    link: Option<Link>,
    looked: Option<Instant>,
}

impl Viewer {
    /// Where to send pictures, but only while an app is using a camera.
    pub fn find(&mut self) -> Option<&Link> {
        if self.link.as_ref().is_some_and(|l| !l.has_reader()) {
            self.link = None;
        }
        if self.link.is_none() && self.looked.is_none_or(|t| t.elapsed() > Duration::from_millis(300)) {
            self.looked = Some(Instant::now());
            self.link = Link::open(NAME).ok().filter(Link::has_reader);
        }
        self.link.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_is_known_by_the_same_name_everywhere() {
        assert_eq!(class(), "{7F0C2A5E-93D1-4B86-A4F7-2D61C09BE8A3}");
        assert!(class_key().ends_with("CLSID\\{7F0C2A5E-93D1-4B86-A4F7-2D61C09BE8A3}"));
    }

    #[test]
    fn every_copy_has_its_own_name() {
        assert_eq!([0, 1, 3].map(camera_name), ["GlowCam", "GlowCam 2", "GlowCam 4"]);
        assert!((0..MOST).all(|i| camera_name(i).starts_with(CAMERA_NAME)), "or GlowCam would film itself");
    }

    #[test]
    fn it_goes_in_program_files() {
        let folder = folder().unwrap();
        assert!(folder.is_absolute() && folder.ends_with("GlowCam"), "{folder:?}");
    }
}
