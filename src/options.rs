//! Every setting of GlowCam by name, for the MCP server (`mcp.rs`): what it is called, what it may be,
//! and how to read and change it. Nothing here touches the running app, so all of it can be tested;
//! `remote.rs` puts the result to work.

use crate::camera::{self, Command, Control, SMOOTH};
use crate::filter::Back;
use crate::settings::Settings;
use crate::sound::Mic;
use crate::vcam::MOST;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// All that can be set, as the app has it now or as it should become.
#[derive(Clone)]
pub struct Wanted {
    pub settings: Settings,
    /// Windows keeps this one, not the settings file.
    pub starts_with_windows: bool,
    /// What the camera should be told.
    pub commands: Vec<Command>,
}

/// What is plugged in, as names and Windows' ids for them, and the controls of the camera in use.
#[derive(Default)]
pub struct Around {
    pub cameras: Vec<(String, String)>,
    pub microphones: Vec<(String, String)>,
    pub controls: Vec<Control>,
}

enum Field {
    /// Percent, as the sliders show it.
    Amount(fn(&mut Settings) -> &mut f32, f64, f64),
    Switch(fn(&mut Wanted) -> &mut bool),
    Colour(fn(&mut Settings) -> &mut [f32; 3]),
    Background,
    Backdrop,
    Sound,
    Folder,
    Copies,
    Camera,
}

pub struct Setting {
    pub name: &'static str,
    /// What the window calls it.
    pub label: &'static str,
    about: &'static str,
    field: Field,
}

const BACKS: [(&str, Back); 4] =
    [("real", Back::Real), ("blur", Back::Blur), ("colour", Back::Colour), ("picture", Back::Picture)];
const USUAL: &str = "usual";
const OFF: &str = "off";

macro_rules! amount {
    ($field:ident) => {
        amount!($field, 0.0, 100.0)
    };
    ($field:ident, $min:expr, $max:expr) => {
        Field::Amount(|s| &mut s.look.$field, $min, $max)
    };
}
macro_rules! switch {
    ($($path:ident).+) => {
        Field::Switch(|w| &mut w.$($path).+)
    };
}
macro_rules! colour {
    ($field:ident) => {
        Field::Colour(|s| &mut s.look.$field)
    };
}

const fn setting(name: &'static str, label: &'static str, about: &'static str, field: Field) -> Setting {
    Setting { name, label, about, field }
}

#[rustfmt::skip]
pub const ALL: [Setting; 40] = [
    setting("look.filters_on", "Filters on", "All filters at once. The background and the view do not depend on it.", switch!(settings.look.on)),
    setting("look.smoothing", "Smoothing", "Smooths the skin.", amount!(smoothing)),
    setting("look.texture", "Keep texture", "How much of the skin's own texture is left after smoothing.", amount!(texture)),
    setting("look.spots", "Remove spots", "Fades spots into the skin.", amount!(spots)),
    setting("look.tan", "Tan", "A tan on all bare skin.", amount!(tan)),
    setting("look.eyes", "Brighten eyes", "", amount!(eyes)),
    setting("look.teeth", "Whiten teeth", "", amount!(teeth)),
    setting("look.lipstick", "Lipstick", "How strong the lipstick is.", amount!(lips)),
    setting("look.lipstick_colour", "Lipstick", "", colour!(lip_colour)),
    setting("look.blush", "Blush", "How strong the blush is.", amount!(blush)),
    setting("look.blush_colour", "Blush", "", colour!(blush_colour)),
    setting("look.eye_tint", "Eye colour", "How strongly the irises are coloured.", amount!(iris)),
    setting("look.eye_tint_colour", "Eye colour", "", colour!(iris_colour)),
    setting("look.bigger_eyes", "Bigger eyes", "", amount!(big_eyes)),
    setting("look.slimmer_face", "Slimmer face", "", amount!(slim)),
    setting("look.auto_light", "Auto light", "Evens out a dark or yellow room.", amount!(auto_light)),
    setting("look.less_grain", "Less grain", "Cleans up a dim picture.", amount!(grain)),
    setting("look.face_light", "Face light", "Light on the face.", amount!(light)),
    setting("look.glow", "Glow", "", amount!(glow)),
    setting("look.warmth", "Warmth", "Below 0 is cooler, above 0 warmer.", amount!(warmth, -100.0, 100.0)),
    setting("look.contrast", "Contrast", "", amount!(contrast)),
    setting("background.mode", "Background", "What is behind the person. \"picture\" needs background.picture.", Field::Background),
    setting("background.blur", "Blur", "How strong the blur is, when the background is \"blur\".", amount!(back_blur)),
    setting("background.colour", "Colour", "For when the background is \"colour\".", colour!(back_colour)),
    setting("background.picture", "Choose picture", "The full path of a JPG or PNG on this PC, for when the background is \"picture\".", Field::Backdrop),
    setting("view.auto_framing", "Auto framing", "Zooms in on the face and follows it.", switch!(settings.look.framing)),
    setting("view.framing_closeness", "Closer", "How close auto framing goes.", amount!(framing_close)),
    setting("view.mirror", "Mirror", "Only in the window. Other apps, photos and videos are never mirrored.", switch!(settings.look.mirror)),
    setting("view.before_after", "Before / after", "Shows the picture without filters on one side of a divider, in the window only. Not kept when GlowCam closes.", switch!(settings.look.split)),
    setting("view.divider", "Divider", "Where that divider is.", amount!(split_at, 2.0, 98.0)),
    setting("view.skin_mask", "Show skin mask", "Shows what counts as skin, in the window only. Not kept when GlowCam closes.", switch!(settings.look.show_mask)),
    setting("recording.photo_timer", "3 second timer", "Photos are taken three seconds after the button.", switch!(settings.photo_timer)),
    setting("recording.sound", "Sound", "\"usual\" for the microphone Windows uses, \"off\" for no sound, or a microphone's name. Not while recording.", Field::Sound),
    setting("recording.folder", "Saved in", "The full path of a folder that exists, for photos and videos, or null for the usual place.", Field::Folder),
    setting("apps.virtual_camera", "Virtual camera", "Lets Zoom, Discord and other apps use the picture. It has to be set up in the window first.", switch!(settings.virtual_camera)),
    setting("apps.webcam_splitter", "Webcam splitter:", "How many GlowCam cameras there are, one for each app.", Field::Copies),
    setting("camera.device", "Camera", "The webcam's name, or null for the first one there is.", Field::Camera),
    setting("program.keep_running", "Keep running when closed", "Closing the window leaves an icon beside the clock.", switch!(settings.stay)),
    setting("program.start_with_windows", "Start with Windows", "Starts as an icon beside the clock at sign-in.", switch!(starts_with_windows)),
    setting("program.hotkeys", "Hotkeys in every app", "Ctrl+Alt with 1 to 9 for looks, F filters, B blur, P photo, R recording.", switch!(settings.hotkeys)),
];

/// What a camera control is called here, such as `camera.white_balance`.
pub fn control_name(control: &str) -> String {
    format!("camera.{}", control.to_lowercase().replace(' ', "_"))
}

/// Every camera control GlowCam knows. A webcam has only some of them.
fn all_controls() -> impl Iterator<Item = &'static str> {
    camera::control_names().chain([SMOOTH])
}

/// Two devices may have the same name, so the second is called "Name (2)".
fn called(devices: &[(String, String)]) -> Vec<String> {
    let twins = |i: usize| devices[..=i].iter().filter(|(name, _)| *name == devices[i].0).count();
    (0..devices.len())
        .map(|i| match twins(i) {
            1 => devices[i].0.clone(),
            n => format!("{} ({n})", devices[i].0),
        })
        .collect()
}

fn name_of(devices: &[(String, String)], id: &str) -> String {
    let at = devices.iter().position(|(_, i)| i == id);
    at.map_or_else(|| "not plugged in".into(), |at| called(devices).swap_remove(at))
}

fn id_of(devices: &[(String, String)], name: &str) -> Option<String> {
    let at = called(devices).iter().position(|n| n.eq_ignore_ascii_case(name))?;
    Some(devices[at].1.clone())
}

pub fn hex(colour: [f32; 3]) -> String {
    let [r, g, b] = colour.map(|v| (v * 255.0).round() as u8);
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn colour(text: &str) -> Option<[f32; 3]> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let all = u32::from_str_radix(digits, 16).ok()?;
    Some([16, 8, 0].map(|by| f32::from((all >> by) as u8) / 255.0))
}

fn quoted(names: &[String]) -> String {
    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
}

fn switch(value: &Value) -> Result<bool, String> {
    value.as_bool().ok_or_else(|| format!("has to be true or false, not {value}"))
}

fn number(value: &Value, min: f64, max: f64) -> Result<f64, String> {
    let number = value.as_f64().ok_or_else(|| format!("has to be a number from {min} to {max}, not {value}"))?;
    if (min..=max).contains(&number) { Ok(number) } else { Err(format!("has to be from {min} to {max}, not {number}")) }
}

fn full_path(value: &Value, what: &str) -> Result<PathBuf, String> {
    let path = value.as_str().map(PathBuf::from).filter(|p| p.is_absolute());
    path.ok_or_else(|| format!("has to be the full path of {what}, not {value}"))
}

impl Setting {
    pub fn group(&self) -> &'static str {
        self.name.split('.').next().unwrap_or_default()
    }

    pub fn read(&self, wanted: &Wanted, around: &Around) -> Value {
        // Reading goes through the same doors as writing, so the two cannot disagree.
        let mut now = wanted.clone();
        match self.field {
            Field::Amount(at, ..) => json!((f64::from(*at(&mut now.settings)) * 1000.0).round() / 10.0),
            Field::Switch(at) => json!(*at(&mut now)),
            Field::Colour(at) => json!(hex(*at(&mut now.settings))),
            Field::Background => json!(BACKS.iter().find(|(_, b)| *b == now.settings.look.back).map(|(name, _)| name)),
            Field::Backdrop => json!(now.settings.backdrop),
            Field::Sound => match &now.settings.mic {
                Mic::Off => json!(OFF),
                Mic::Usual => json!(USUAL),
                Mic::Chosen(id) => json!(name_of(&around.microphones, id)),
            },
            Field::Folder => json!(now.settings.folder),
            Field::Copies => json!(now.settings.copies.max(1)),
            Field::Camera => json!(now.settings.camera.map(|id| name_of(&around.cameras, &id))),
        }
    }

    /// Changes it in `wanted`, or says what is wrong with the value.
    fn write(&self, wanted: &mut Wanted, value: &Value, around: &Around) -> Result<(), String> {
        let settings = &mut wanted.settings;
        match self.field {
            Field::Amount(at, min, max) => *at(settings) = (number(value, min, max)? / 100.0) as f32,
            Field::Switch(at) => *at(wanted) = switch(value)?,
            Field::Colour(at) => {
                let colour = value.as_str().and_then(colour);
                *at(settings) = colour.ok_or_else(|| format!("has to be a colour such as \"#B82A3D\", not {value}"))?;
            }
            Field::Background => {
                let back = BACKS.iter().find(|(name, _)| Some(*name) == value.as_str());
                let names = BACKS.map(|(name, _)| name.to_owned());
                settings.look.back = back.ok_or_else(|| format!("has to be one of {}, not {value}", quoted(&names)))?.1;
            }
            Field::Backdrop => settings.backdrop = Some(full_path(value, "a JPG or PNG picture")?),
            Field::Sound => {
                settings.mic = match value.as_str() {
                    Some(OFF) => Mic::Off,
                    Some(USUAL) => Mic::Usual,
                    name => {
                        let id = name.and_then(|n| id_of(&around.microphones, n));
                        let names = [vec![USUAL.into(), OFF.into()], called(&around.microphones)].concat();
                        Mic::Chosen(id.ok_or_else(|| format!("has to be one of {}, not {value}", quoted(&names)))?)
                    }
                };
            }
            Field::Folder if value.is_null() => settings.folder = None,
            Field::Folder => {
                let folder = full_path(value, "a folder")?;
                if !folder.is_dir() {
                    return Err(format!("has to be a folder that exists, and {} is not one", folder.display()));
                }
                settings.folder = Some(folder);
            }
            Field::Copies => {
                let count = value.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| (1..=MOST).contains(n));
                settings.copies =
                    count.ok_or_else(|| format!("has to be a whole number from 1 to {MOST}, not {value}"))?;
            }
            Field::Camera if value.is_null() => settings.camera = None,
            Field::Camera => {
                let id = value.as_str().and_then(|n| id_of(&around.cameras, n));
                let names = called(&around.cameras);
                settings.camera = Some(id.ok_or_else(|| {
                    if names.is_empty() {
                        "cannot be changed now: the cameras are only known while the webcam is on".into()
                    } else {
                        format!("has to be null or one of {}, not {value}", quoted(&names))
                    }
                })?);
            }
        }
        Ok(())
    }

    fn schema(&self) -> Value {
        let mut schema = match self.field {
            Field::Amount(_, min, max) => json!({ "type": "number", "minimum": min, "maximum": max }),
            Field::Switch(_) => json!({ "type": "boolean" }),
            Field::Colour(_) => json!({ "type": "string", "pattern": "^#[0-9A-Fa-f]{6}$" }),
            Field::Background => json!({ "type": "string", "enum": BACKS.map(|(name, _)| name) }),
            Field::Backdrop | Field::Sound => json!({ "type": "string" }),
            Field::Folder | Field::Camera => json!({ "type": ["string", "null"] }),
            Field::Copies => json!({ "type": "integer", "minimum": 1, "maximum": MOST }),
        };
        let unit = if matches!(self.field, Field::Amount(..)) { " In percent." } else { "" };
        schema["description"] = json!(format!("{}{unit}", self.about).trim());
        schema
    }

    fn listing(&self, wanted: &Wanted, around: &Around) -> Value {
        let mut line = self.schema();
        line["value"] = self.read(wanted, around);
        line["label"] = json!(self.label.trim_end_matches(':'));
        match self.field {
            Field::Camera => line["choices"] = json!(called(&around.cameras)),
            Field::Sound => {
                line["choices"] = json!([vec![USUAL.into(), OFF.into()], called(&around.microphones)].concat());
            }
            _ => {}
        }
        line
    }
}

/// The settings a call may name, each with what it may be.
pub fn schema() -> Value {
    let mut all: Map<String, Value> = ALL.iter().map(|s| (s.name.to_owned(), s.schema())).collect();
    for control in all_controls() {
        let schema = if control == SMOOTH {
            json!({ "type": "boolean", "description": "Keeps the video at full speed in a dark room." })
        } else {
            let about = "A number in the range settings_list gives for this webcam, or \"auto\" if it can do that.";
            json!({ "type": ["number", "string"], "description": about })
        };
        all.insert(control_name(control), schema);
    }
    json!({ "type": "object", "properties": all, "additionalProperties": false, "minProperties": 1 })
}

fn control_listing(control: &Control) -> Value {
    json!({
        "label": control.name,
        "value": if control.auto == Some(true) { json!("auto") } else { json!(control.value) },
        "now": control.value,
        "minimum": control.min,
        "maximum": control.max,
        "step": control.step,
        "default": control.default,
        "can_be_auto": control.auto.is_some(),
    })
}

/// Every setting with its value and what it may be, or only one group of them.
pub fn list(wanted: &Wanted, around: &Around, group: Option<&str>) -> Result<Value, String> {
    let mut all = Map::new();
    for setting in ALL.iter().filter(|s| group.is_none_or(|g| s.group() == g)) {
        all.insert(setting.name.into(), setting.listing(wanted, around));
    }
    if group.is_none_or(|g| g == "camera") {
        if let Some(on) = camera::is_smooth(&around.controls) {
            all.insert(control_name(SMOOTH), json!({ "type": "boolean", "label": SMOOTH, "value": on }));
        }
        for control in around.controls.iter().filter(|c| c.name != SMOOTH) {
            all.insert(control_name(control.name), control_listing(control));
        }
    }
    if all.is_empty() {
        return Err(format!(
            "There is no group {}. The groups are {}.",
            group.unwrap_or_default(),
            groups().join(", ")
        ));
    }
    Ok(Value::Object(all))
}

pub fn groups() -> Vec<&'static str> {
    let mut groups: Vec<&str> = ALL.iter().map(Setting::group).collect();
    groups.dedup();
    groups
}

/// What to tell the camera for this value of one of its controls.
fn command(name: &'static str, value: &Value, controls: &[Control]) -> Result<Command, String> {
    if controls.is_empty() {
        return Err("cannot be changed now: the webcam is off or still starting".into());
    }
    let missing = || "is not something this webcam has".to_owned();
    if name == SMOOTH {
        camera::is_smooth(controls).ok_or_else(missing)?;
        return camera::make_smooth(controls, switch(value)?).ok_or_else(missing);
    }
    let control = controls.iter().find(|c| c.name == name).ok_or_else(missing)?;
    if value == "auto" {
        return match control.auto {
            Some(_) => Ok(Command::Auto(control.name, true)),
            None => Err("cannot be \"auto\" on this webcam".into()),
        };
    }
    let number = number(value, control.min, control.max)?;
    let steps = ((number - control.min) / control.step).round();
    Ok(Command::Value(control.name, (control.min + steps * control.step).clamp(control.min, control.max)))
}

/// Works out what these changes come to. One wrong value refuses all of them.
pub fn change(now: &Wanted, changes: &Map<String, Value>, around: &Around) -> Result<Wanted, String> {
    let (mut wanted, mut problems) = (now.clone(), Vec::new());
    for (name, value) in changes {
        let done = if let Some(setting) = ALL.iter().find(|s| s.name == name) {
            setting.write(&mut wanted, value, around)
        } else if let Some(control) = all_controls().find(|c| control_name(c) == *name) {
            command(control, value, &around.controls).map(|c| wanted.commands.push(c))
        } else {
            Err("is not a setting. settings_list has them all".into())
        };
        if let Err(problem) = done {
            problems.push(format!("{name} {problem}."));
        }
    }
    let settings = &wanted.settings;
    if settings.look.back == Back::Picture && settings.backdrop.is_none() {
        problems.push("background.mode can only be \"picture\" once background.picture is set.".into());
    }
    if settings.camera != now.settings.camera && !wanted.commands.is_empty() {
        problems.push("Change camera.device first, and the new camera's controls in a second call.".into());
    }
    if problems.is_empty() { Ok(wanted) } else { Err(format!("Nothing was changed. {}", problems.join(" "))) }
}

/// Whether a picture for the background can be used.
pub fn check_picture(path: &Path) -> Result<(), String> {
    let good = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()).is_ok_and(|r| r.decode().is_ok());
    if good { Ok(()) } else { Err(format!("{} could not be opened as a JPG or PNG picture.", path.display())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Look;
    use std::collections::BTreeSet;

    fn wanted() -> Wanted {
        Wanted { settings: Settings::default(), starts_with_windows: false, commands: Vec::new() }
    }

    fn around() -> Around {
        let device = |name: &str, id: &str| (name.to_owned(), id.to_owned());
        Around {
            cameras: vec![device("Webcam", "cam-1"), device("Webcam", "cam-2")],
            microphones: vec![device("Desk mic", "mic-1")],
            controls: camera::pretend_controls(),
        }
    }

    fn set(changes: Value) -> Result<Wanted, String> {
        change(&wanted(), changes.as_object().unwrap(), &around())
    }

    /// Every value in the saved settings, by its path.
    fn leaves(value: &Value, at: &str, out: &mut Vec<(String, Value)>) {
        match value {
            Value::Object(fields) if !fields.is_empty() => {
                fields.iter().for_each(|(name, v)| leaves(v, &format!("{at}/{name}"), out));
            }
            _ => out.push((at.to_owned(), value.clone())),
        }
    }

    fn saved(settings: &Settings) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        leaves(&serde_json::to_value(settings).unwrap(), "", &mut out);
        out
    }

    /// Another value than the one it has, that it accepts.
    fn another(setting: &Setting) -> Value {
        let now = setting.read(&wanted(), &around());
        match setting.field {
            Field::Amount(..) => json!(if now == json!(33.0) { 44.0 } else { 33.0 }),
            Field::Switch(_) => json!(!now.as_bool().unwrap()),
            Field::Colour(_) => json!("#123456"),
            Field::Background => json!("blur"),
            Field::Backdrop => json!(std::env::temp_dir().join("beach.png")),
            Field::Sound => json!("Desk mic"),
            Field::Folder => json!(std::env::temp_dir()),
            Field::Copies => json!(3),
            Field::Camera => json!("Webcam (2)"),
        }
    }

    /// Fails when the app remembers something that the MCP server cannot change.
    #[test]
    fn everything_the_app_remembers_can_be_set() {
        let usual = saved(&Settings::default());
        // Looks and camera controls are lists of the person's own. look_save and look_delete change
        // the first, and `every_camera_control_can_be_set` is about the second.
        let mut reached: BTreeSet<String> = ["/presets", "/controls"].map(String::from).into();
        for setting in &ALL {
            let value = another(setting);
            let after = set(json!({ setting.name: value })).unwrap();
            assert_eq!(setting.read(&after, &around()), value, "{} reads back", setting.name);
            let now = saved(&after.settings);
            let changed: Vec<String> =
                usual.iter().filter(|line| !now.contains(line)).map(|(path, _)| path.clone()).collect();
            let elsewhere = after.starts_with_windows;
            assert_eq!(changed.len() + usize::from(elsewhere), 1, "{} changes one thing: {changed:?}", setting.name);
            reached.extend(changed);
        }
        let missing: Vec<_> = usual.iter().map(|(path, _)| path).filter(|path| !reached.contains(*path)).collect();
        assert!(missing.is_empty(), "these are saved, but no setting in options.rs changes them: {missing:?}");
    }

    /// Fails when the window has a slider, box or colour that the MCP server does not know.
    #[test]
    fn everything_in_the_window_can_be_set() {
        let window = include_str!("sidebar.rs");
        let mut seen = 0;
        for call in ["amount(ui, ", "tint(ui, ", ".checkbox("] {
            for (at, _) in window.match_indices(call) {
                let rest = &window[at + call.len()..];
                let rest = &rest[..rest.find([';', '{']).unwrap_or(rest.len())];
                // The helpers themselves, and the camera's own controls, have no fixed label.
                let Some(label) = rest.split('"').nth(1) else { continue };
                let known = ALL.iter().any(|s| s.label == label) || label == SMOOTH || label == "Auto";
                assert!(known, "the window has \"{label}\", but options.rs does not");
                seen += 1;
            }
        }
        assert!(seen > 25, "only {seen} were found, so this test no longer reads sidebar.rs well");
    }

    #[test]
    fn every_camera_control_can_be_set() {
        let around = around();
        let listed = list(&wanted(), &around, Some("camera")).unwrap();
        for control in &around.controls {
            let name = control_name(control.name);
            assert!(listed[&name].is_object(), "{name} is listed");
            assert!(schema()["properties"][&name].is_object(), "{name} is in the tool's description");
            let value = if control.name == SMOOTH { json!(false) } else { json!(control.max) };
            let after = set(json!({ name.as_str(): value })).unwrap();
            assert!(matches!(after.commands[..], [Command::Value(n, _)] if n == control.name), "{name}");
        }
        assert_eq!(around.controls.len(), all_controls().count(), "the pretend camera has every control");
        let auto = set(json!({ "camera.exposure": "auto" })).unwrap();
        assert!(matches!(auto.commands[..], [Command::Auto("Exposure", true)]));
        let near = set(json!({ "camera.white_balance": 4003.7 })).unwrap();
        assert!(matches!(near.commands[..], [Command::Value(_, 4000.0)]), "goes to the nearest step");
    }

    #[test]
    fn names_are_used_once_and_all_are_described() {
        let names: BTreeSet<_> = ALL.iter().map(|s| s.name).collect();
        assert_eq!(names.len(), ALL.len());
        let schema = schema();
        assert!(ALL.iter().all(|s| schema["properties"][s.name].is_object()));
        let all = list(&wanted(), &around(), None).unwrap();
        assert_eq!(all.as_object().unwrap().len(), ALL.len() + all_controls().count());
    }

    #[test]
    fn wrong_values_are_refused_and_nothing_changes() {
        for (name, value, hint) in [
            ("look.smoothing", json!(101), "from 0 to 100"),
            ("look.smoothing", json!("a lot"), "a number"),
            ("look.warmth", json!(-101), "from -100 to 100"),
            ("view.divider", json!(0), "from 2 to 98"),
            ("look.filters_on", json!(1), "true or false"),
            ("look.lipstick_colour", json!("red"), "#B82A3D"),
            ("look.lipstick_colour", json!("#+12345"), "#B82A3D"),
            ("background.mode", json!("beach"), "\"blur\""),
            ("background.mode", json!("picture"), "background.picture"),
            ("background.picture", json!("beach.png"), "full path"),
            ("recording.folder", json!("C:\\no such folder"), "exists"),
            ("recording.sound", json!("Another mic"), "\"Desk mic\""),
            ("apps.webcam_splitter", json!(MOST + 1), "from 1 to"),
            ("apps.webcam_splitter", json!(1.5), "whole number"),
            ("camera.device", json!("Another"), "\"Webcam (2)\""),
            ("camera.exposure", json!(9), "from "),
            ("camera.brightness", json!("auto"), "cannot be \"auto\""),
            ("look.shine", json!(1), "not a setting"),
        ] {
            let error = set(json!({ "look.tan": 50, name: value })).err().expect(name);
            assert!(error.starts_with("Nothing was changed.") && error.contains(hint), "{name}: {error}");
        }
        let error = set(json!({ "camera.device": "Webcam", "camera.zoom": 100 })).err().unwrap();
        assert!(error.contains("second call"), "{error}");
        let off = change(&wanted(), json!({ "camera.zoom": 100 }).as_object().unwrap(), &Around::default());
        assert!(off.err().unwrap().contains("webcam is off"));
        assert!(list(&wanted(), &around(), Some("lights")).unwrap_err().contains("background"));
    }

    #[test]
    fn several_at_once_and_the_rest_stays() {
        let after = set(json!({ "look.smoothing": 25, "look.blush_colour": "#ff8000", "view.mirror": false })).unwrap();
        let blush_colour = [1.0, 128.0 / 255.0, 0.0];
        assert_eq!(after.settings.look, Look { smoothing: 0.25, blush_colour, mirror: false, ..Look::NATURAL });
    }
}
