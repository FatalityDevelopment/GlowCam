//! What GlowCam remembers: a small text file in the person's own app data folder.

use crate::filter::Look;
use crate::sound::Mic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, w};

/// How a camera control was left by the person.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kept {
    Auto,
    Value(f64),
}

/// Camera controls by name. Only the ones the person has touched.
pub type Controls = BTreeMap<String, Kept>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub look: Look,
    /// The picture behind you, if this look uses one.
    pub backdrop: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub look: Look,
    pub presets: Vec<Preset>,
    pub backdrop: Option<PathBuf>,
    /// The chosen camera, or none for the first one there is.
    pub camera: Option<String>,
    pub controls: BTreeMap<String, Controls>,
    pub virtual_camera: bool,
    /// How many GlowCam cameras there are, one for each app.
    pub copies: usize,
    pub mic: Mic,
    pub photo_timer: bool,
    /// Where photos and videos go, or none for the usual place.
    pub folder: Option<PathBuf>,
    pub hotkeys: bool,
    /// Closing the window leaves GlowCam beside the clock.
    pub stay: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            look: Look::NATURAL,
            presets: Vec::new(),
            backdrop: None,
            camera: None,
            controls: BTreeMap::new(),
            virtual_camera: true,
            copies: 1,
            mic: Mic::Usual,
            photo_timer: false,
            folder: None,
            hotkeys: true,
            stay: false,
        }
    }
}

/// `GLOWCAM_SETTINGS` names another file, so a test copy never touches the real one.
pub fn file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("GLOWCAM_SETTINGS") {
        return Some(path.into());
    }
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("GlowCam").join("settings.json"))
}

impl Settings {
    /// Anything missing or unreadable falls back to the usual settings.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        match serde_json::from_str::<Self>(&text) {
            Ok(mut settings) => {
                // These are for a quick look, not for keeping.
                (settings.look.split, settings.look.show_mask) = (false, false);
                settings
            }
            Err(_) => {
                // Kept, so a slip while editing it by hand does not cost anyone their looks.
                let _ = std::fs::copy(path, path.with_extension("broken.json"));
                Self::default()
            }
        }
    }

    /// Written beside the old file first, so a crash halfway cannot lose both.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(new, path)
    }

    /// Saves a look under this name, replacing one that already has it.
    pub fn keep(&mut self, preset: Preset) {
        match self.presets.iter_mut().find(|p| p.name == preset.name) {
            Some(old) => *old = preset,
            None => self.presets.push(preset),
        }
    }
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

fn start_command() -> Option<String> {
    Some(format!("\"{}\" --hidden", std::env::current_exe().ok()?.display()))
}

/// Whether Windows starts this very copy of GlowCam at sign-in.
pub fn starts_with_windows() -> bool {
    let mut text = [0_u16; 1024];
    let mut size = size_of_val(&text) as u32;
    let read = unsafe {
        let to = Some(text.as_mut_ptr().cast());
        RegGetValueW(HKEY_CURRENT_USER, RUN, w!("GlowCam"), RRF_RT_REG_SZ, None, to, Some(&mut size))
    };
    let length = text.iter().position(|c| *c == 0).unwrap_or(0);
    read.is_ok() && Some(String::from_utf16_lossy(&text[..length])) == start_command()
}

pub fn start_with_windows(on: bool) -> windows::core::Result<()> {
    if !on {
        return unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("GlowCam")) }.ok();
    }
    let text = HSTRING::from(start_command().unwrap_or_default());
    let with_end: Vec<u16> = text.iter().copied().chain([0]).collect();
    let (data, size) = (with_end.as_ptr().cast(), size_of_val(&with_end[..]) as u32);
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("GlowCam"), REG_SZ.0, Some(data), size) }.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Back;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("glowcam-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder.join("settings.json")
    }

    #[test]
    fn comes_back_as_it_was_left() {
        let path = scratch("round");
        let mut settings = Settings { camera: Some("cam".into()), stay: true, ..Default::default() };
        settings.look.smoothing = 0.25;
        settings.look.back = Back::Picture;
        settings.look.split = true;
        settings.backdrop = Some("C:\\pictures\\beach.png".into());
        settings.controls.entry("cam".into()).or_default().insert("Exposure".into(), Kept::Value(-5.0));
        settings.mic = Mic::Chosen("mic".into());
        settings.copies = 3;
        settings.keep(Preset { name: "Work".into(), look: Look::SOFT, backdrop: None });
        settings.keep(Preset { name: "Work".into(), look: Look::STUDIO, backdrop: None });
        settings.save(&path).unwrap();
        settings.save(&path).unwrap();

        let back = Settings::load(&path);
        assert!(!back.look.split, "the divider is not kept");
        settings.look.split = false;
        assert_eq!(back, settings);
        assert_eq!((back.presets.len(), back.presets[0].look), (1, Look::STUDIO));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn copes_with_missing_old_and_broken_files() {
        let path = scratch("odd");
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"look":{"smoothing":0.1,"gone":3},"hotkeys":false}"#).unwrap();
        let old = Settings::load(&path);
        assert!(!old.hotkeys && old.look == Look { smoothing: 0.1, ..Look::NATURAL }, "{old:?}");
        std::fs::write(&path, "{ half a fi").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(path.with_extension("broken.json").exists());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
