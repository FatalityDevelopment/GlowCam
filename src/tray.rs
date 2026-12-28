//! The icon beside the clock, keys that work in any app, and making sure only one GlowCam runs.

use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
use windows::core::HSTRING;

/// Another copy was started, so the window should come back.
pub static SHOW: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wish {
    Show,
    Filters,
    Blur,
    Photo,
    Record,
    /// The look with this place in the list.
    Preset(usize),
    Quit,
}

const DIGITS: [Code; 9] = [
    Code::Digit1,
    Code::Digit2,
    Code::Digit3,
    Code::Digit4,
    Code::Digit5,
    Code::Digit6,
    Code::Digit7,
    Code::Digit8,
    Code::Digit9,
];

fn keys() -> Vec<(HotKey, Wish)> {
    let with = Some(Modifiers::CONTROL | Modifiers::ALT);
    let digits = DIGITS.iter().enumerate().map(|(i, code)| (HotKey::new(with, *code), Wish::Preset(i)));
    let letters =
        [(Code::KeyF, Wish::Filters), (Code::KeyB, Wish::Blur), (Code::KeyP, Wish::Photo), (Code::KeyR, Wish::Record)];
    let letters = letters.map(|(code, wish)| (HotKey::new(with, code), wish));
    letters.into_iter().chain(digits).collect()
}

pub struct Tray {
    pub wishes: Receiver<Wish>,
    icon: Option<TrayIcon>,
    filters: CheckMenuItem,
    blur: CheckMenuItem,
    record: MenuItem,
    was_recording: bool,
    manager: Option<GlobalHotKeyManager>,
    /// The keys that are ours right now.
    held: Vec<HotKey>,
}

const START: &str = "Start recording";

impl Tray {
    /// Must be made on the window's own thread.
    pub fn new(ctx: &egui::Context) -> Self {
        let (tell, wishes) = channel();
        let teller = |tell: &Sender<Wish>| {
            let (tell, ctx) = (tell.clone(), ctx.clone());
            move |wish| {
                let _ = tell.send(wish);
                ctx.request_repaint();
            }
        };

        let show = MenuItem::new("Show GlowCam", true, None);
        let filters = CheckMenuItem::new("Filters on", true, true, None);
        let blur = CheckMenuItem::new("Blur background", true, false, None);
        let photo = MenuItem::new("Take a photo", true, None);
        let record = MenuItem::new(START, true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        let lines = [PredefinedMenuItem::separator(), PredefinedMenuItem::separator()];
        let _ = menu.append_items(&[&show, &filters, &blur, &lines[0], &photo, &record, &lines[1], &quit]);

        let choices = [
            (show.id().clone(), Wish::Show),
            (filters.id().clone(), Wish::Filters),
            (blur.id().clone(), Wish::Blur),
            (photo.id().clone(), Wish::Photo),
            (record.id().clone(), Wish::Record),
            (quit.id().clone(), Wish::Quit),
        ];
        let say = teller(&tell);
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some((_, wish)) = choices.iter().find(|(id, _)| *id == event.id) {
                say(*wish);
            }
        })));
        let say = teller(&tell);
        TrayIconEvent::set_event_handler(Some(move |event| {
            let left = MouseButton::Left;
            if matches!(event, TrayIconEvent::Click { button, button_state: MouseButtonState::Up, .. } if button == left)
            {
                say(Wish::Show);
            }
        }));
        let say = teller(&tell);
        let known: Vec<_> = keys().iter().map(|(key, wish)| (key.id(), *wish)).collect();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            let ours = known.iter().find(|(id, _)| *id == event.id());
            if let Some((_, wish)) = ours.filter(|_| event.state() == HotKeyState::Pressed) {
                say(*wish);
            }
        }));

        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("GlowCam")
            .with_icon(icon(false))
            .build()
            .ok();
        Self {
            wishes,
            icon,
            filters,
            blur,
            record,
            was_recording: false,
            manager: GlobalHotKeyManager::new().ok(),
            held: Vec::new(),
        }
    }

    /// Whether there is an icon to come back from.
    pub fn is_there(&self) -> bool {
        self.icon.is_some()
    }

    pub fn tick_boxes(&self, filters: bool, blur: bool) {
        for (item, on) in [(&self.filters, filters), (&self.blur, blur)] {
            if item.is_checked() != on {
                item.set_checked(on);
            }
        }
    }

    /// The icon turns red while recording, so nobody is filmed without a sign of it.
    pub fn show_recording(&mut self, on: bool) {
        if self.was_recording == on {
            return;
        }
        self.was_recording = on;
        self.record.set_text(if on { "Stop recording" } else { START });
        if let Some(icon_) = &self.icon {
            let _ = icon_.set_icon(Some(icon(on)));
            let _ = icon_.set_tooltip(Some(if on { "GlowCam is recording" } else { "GlowCam" }));
        }
    }

    /// Takes the keys, but only for looks that exist, so the rest keep working in other apps.
    /// Returns false if another program already has one of them.
    pub fn listen(&mut self, on: bool, presets: usize) -> bool {
        let Some(manager) = &self.manager else { return !on };
        let _ = manager.unregister_all(&self.held);
        self.held.clear();
        if !on {
            return true;
        }
        let wanted = keys().into_iter().filter(|(_, wish)| !matches!(wish, Wish::Preset(i) if *i >= presets));
        let mut all = true;
        for (key, _) in wanted {
            match manager.register(key) {
                Ok(()) => self.held.push(key),
                Err(_) => all = false,
            }
        }
        all
    }
}

/// A soft pink disc with a dark lens, drawn here so there is no picture file to keep.
fn picture(size: u32) -> Vec<u8> {
    let half = size as f32 / 2.0;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = ((x as f32 + 0.5 - half) / half, (y as f32 + 0.5 - half) / half);
            let far = dx.hypot(dy);
            let inside = |edge: f32| ((edge - far) * half + 0.5).clamp(0.0, 1.0);
            let shine = ((0.22 - (dx + 0.18).hypot(dy + 0.18)) * half + 0.5).clamp(0.0, 1.0);
            let mut colour = [255.0, 120.0 + 60.0 * -dy, 165.0 + 40.0 * dx];
            for (value, (dark, light)) in colour.iter_mut().zip([(38.0, 255.0), (26.0, 235.0), (48.0, 245.0)]) {
                *value += (dark - *value) * inside(0.58);
                *value += (light - *value) * shine;
            }
            out.extend(colour.map(|v: f32| v.clamp(0.0, 255.0) as u8));
            out.push((inside(0.97) * 255.0) as u8);
        }
    }
    out
}

fn icon(recording: bool) -> Icon {
    let mut rgba = picture(32);
    if recording {
        // A red dot in the corner, large enough to see at the size Windows draws it.
        for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let far = ((i % 32) as f32 - 22.0).hypot((i / 32) as f32 - 22.0);
            if far < 9.5 {
                px.copy_from_slice(if far < 7.5 { &[235, 30, 40, 255] } else { &[255, 255, 255, 255] });
            }
        }
    }
    Icon::from_rgba(rgba, 32, 32).expect("the sizes match")
}

pub fn window_icon() -> egui::IconData {
    egui::IconData { rgba: picture(64), width: 64, height: 64 }
}

/// A copy with settings of its own, as in a test, does not count as the same GlowCam.
fn event_name() -> HSTRING {
    let own = std::env::var_os("GLOWCAM_SETTINGS").is_some();
    HSTRING::from(if own { "Local\\GlowCam-Show-Test" } else { "Local\\GlowCam-Show" })
}

/// Two copies would fight over the webcam. The second one asks the first to show itself, and
/// this returns false to say it should close.
pub fn is_only_one(show: bool) -> bool {
    unsafe {
        let Ok(event) = CreateEventW(None, false, false, &event_name()) else { return true };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if show {
                let _ = SetEvent(event);
            }
            let _ = CloseHandle(event);
            return false;
        }
        // Left open on purpose: Windows closes it when GlowCam ends.
        let _ = event;
        true
    }
}

/// Runs `asked` whenever another copy was started.
pub fn when_started_again(asked: impl Fn() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let Ok(event) = CreateEventW(None, false, false, &event_name()) else { return };
        while WaitForSingleObject(event, INFINITE) == WAIT_OBJECT_0 {
            asked();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_does_one_thing() {
        let keys = keys();
        for (i, (key, wish)) in keys.iter().enumerate() {
            for (other, its) in &keys[i + 1..] {
                assert!(key.id() != other.id() && wish != its);
            }
        }
    }

    #[test]
    fn the_icon_is_round_and_see_through_at_the_corners() {
        let icon = picture(32);
        assert_eq!(icon.len(), 32 * 32 * 4);
        assert_eq!(icon[3], 0);
        assert_eq!(icon[(16 * 32 + 16) * 4 + 3], 255);
    }
}
