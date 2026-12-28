//! The open app's side of the MCP server (`mcp.rs`). It listens on this PC's loopback address only, and
//! every call has to carry this run's token. The calls are carried out by the window's own thread, on
//! the same values its sliders use, so the window always shows what was changed.

use crate::app::{App, BUILT_IN, LONGEST_NAME, can_be_called};
use crate::camera::Command;
use crate::errand;
use crate::mcp;
use crate::options::{self, Around, Wanted};
use crate::settings;
use crate::sound::{self, Mic};
use crate::vcam::{Setup, camera_name};
use serde_json::{Map, Value, json};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// A program without the token must not fill the memory or keep a thread waiting.
const LONGEST_CALL: u64 = 1 << 20;
const TO_SEND: Duration = Duration::from_secs(5);
/// How long the window may be busy before a call is given up.
const TO_START: Duration = Duration::from_secs(15);

type Answer = Result<String, String>;

/// One call from an agent.
pub struct Call {
    pub tool: String,
    pub args: Value,
    reply: Sender<Answer>,
    /// Whoever sets this first decides whether it is carried out or given up.
    claimed: Arc<AtomicBool>,
}

impl Call {
    /// False if the agent has been told already that it did not happen.
    pub fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    pub fn answer(self, answer: Answer) {
        let _ = self.reply.send(answer);
    }
}

/// Nobody can guess it: the hashers get their keys from Windows' random numbers.
fn new_token() -> String {
    let part = || {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

/// Listens on a free port, and returns it with the calls that come in. `wake` runs for each of them.
pub fn listen(token: String, wake: impl Fn() + Clone + Send + 'static) -> io::Result<(u16, Receiver<Call>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let (calls, inbox) = channel();
    std::thread::Builder::new().name("agents".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let (calls, token, wake) = (calls.clone(), token.clone(), wake.clone());
            std::thread::spawn(move || {
                let answer = match hear(&stream, &token, &calls, wake) {
                    Ok(done) => json!({ "done": done }),
                    Err(problem) => json!({ "problem": problem }),
                };
                let _ = writeln!(&stream, "{answer}");
            });
        }
    })?;
    Ok((port, inbox))
}

/// Reads one call, passes it on and waits for its answer.
fn hear(stream: &TcpStream, token: &str, calls: &Sender<Call>, wake: impl Fn()) -> Answer {
    let _ = stream.set_read_timeout(Some(TO_SEND));
    let mut line = String::new();
    let read = BufReader::new(stream.take(LONGEST_CALL)).read_line(&mut line);
    read.map_err(|_| "The call could not be read.")?;
    let call: Value = serde_json::from_str(&line).unwrap_or_default();
    if call["token"].as_str() != Some(token) {
        return Err("Refused: that is not this GlowCam's token.".into());
    }
    let (reply, answer) = channel();
    let claimed = Arc::new(AtomicBool::new(false));
    let tool = call["tool"].as_str().unwrap_or_default().to_owned();
    let closing = |_| "GlowCam is closing.".to_owned();
    calls.send(Call { tool, args: call["args"].clone(), reply, claimed: claimed.clone() }).map_err(|_| closing(()))?;
    wake();
    if let Ok(answer) = answer.recv_timeout(TO_START) {
        return answer;
    }
    if !claimed.swap(true, Ordering::AcqRel) {
        return Err("Nothing was changed: GlowCam is busy. It may be waiting for a file to be chosen.".into());
    }
    answer.recv().map_err(|_| closing(()))?
}

fn text<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    args[name].as_str().map(str::trim).ok_or_else(|| format!("Pass \"{name}\" as text."))
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

impl App {
    /// Lets agents in from now on.
    pub fn listen(&mut self) {
        let (token, ctx) = (new_token(), self.ctx.clone());
        let ready = listen(token.clone(), move || ctx.request_repaint())
            .and_then(|(port, calls)| mcp::remember(self.is_trial(), port, &token).map(|()| calls));
        match ready {
            Ok(calls) => self.calls = Some(calls),
            Err(e) => self.save_problem = format!("AI agents cannot reach GlowCam: {e}"),
        }
    }

    pub fn answer_calls(&mut self) {
        let waiting: Vec<Call> = self.calls.as_ref().map(|c| c.try_iter().collect()).unwrap_or_default();
        for call in waiting.into_iter().filter(Call::claim) {
            if let "photo_take" | "recording_start" | "recording_stop" = call.tool.as_str() {
                match self.set_out(&call.tool) {
                    Ok(errand) => self.wait_for(call, errand),
                    Err(problem) => call.answer(Err(problem)),
                }
                continue;
            }
            let answer = self.carry_out(&call.tool, &call.args);
            call.answer(answer);
        }
    }

    fn carry_out(&mut self, tool: &str, args: &Value) -> Answer {
        match tool {
            "settings_list" => {
                let group = args["group"].as_str();
                let around = self.around();
                Ok(pretty(&options::list(&self.wanted(), &around, group)?))
            }
            "settings_set" => {
                let changes = args["settings"].as_object().filter(|c| !c.is_empty());
                self.set(changes.ok_or("Pass \"settings\" as an object, such as {\"look.smoothing\": 40}.")?)
            }
            "status" => Ok(pretty(&self.status())),
            "look_use" => {
                let index = self.find_look(text(args, "name")?)?;
                self.use_preset(index);
                let problem = std::mem::take(&mut self.backdrop_problem);
                if problem.is_empty() {
                    Ok(self.now_wearing())
                } else {
                    Err(format!("{} {problem}", self.now_wearing()))
                }
            }
            "look_save" => {
                let name = text(args, "name")?;
                if !can_be_called(name) {
                    return Err(format!(
                        "A look needs a name of 1 to {LONGEST_NAME} characters that is not one of the built-in looks."
                    ));
                }
                if self.settings.presets.iter().any(|p| p.name == name) && args["replace"] != true {
                    return Err(format!(
                        "There is a look called {name} already. Pass \"replace\": true to save over it."
                    ));
                }
                self.keep_preset(name.to_owned());
                Ok(format!("Saved the look as {name}."))
            }
            "look_delete" => {
                let name = text(args, "name")?;
                let own = self.find_look(name)?.checked_sub(BUILT_IN.len());
                let gone = self.settings.presets.remove(own.ok_or("The built-in looks cannot be deleted.")?);
                // The window may be asking about a look by its place in the list.
                self.deleting = None;
                Ok(format!("Deleted the look {}.", gone.name))
            }
            "camera_reset" => {
                if self.around().controls.is_empty() {
                    return Err("The webcam is off, still starting, or has no controls.".into());
                }
                self.control(Command::Reset);
                Ok("The webcam's controls are back to how it came.".into())
            }
            "camera_refresh" => {
                if self.camera.is_none() {
                    return Err("The webcam is off. GlowCam turns it on when its window or an app needs it.".into());
                }
                self.open_camera();
                Ok("Looking for webcams. status has them in a moment.".into())
            }
            _ => Err(format!("This GlowCam has no tool {tool}. It may be another version.")),
        }
    }

    fn wanted(&self) -> Wanted {
        let settings = settings::Settings { look: self.look, ..self.settings.clone() };
        Wanted { settings, starts_with_windows: self.starts_with_windows, commands: Vec::new() }
    }

    fn around(&mut self) -> Around {
        self.microphones = sound::microphones();
        let camera = self.camera.as_ref().map(|c| &c.shared);
        Around {
            cameras: camera.map(|c| c.cameras.lock().unwrap().clone()).unwrap_or_default(),
            microphones: self.microphones.clone(),
            controls: camera.map(|c| c.controls.lock().unwrap().clone()).unwrap_or_default(),
        }
    }

    /// Checks everything first, so a call that fails has changed nothing.
    fn set(&mut self, changes: &Map<String, Value>) -> Answer {
        let (now, around) = (self.wanted(), self.around());
        let wanted = options::change(&now, changes, &around)?;
        let (old, new) = (&now.settings, wanted.settings);
        if new.mic != old.mic && self.recording().is_some() {
            return Err("Nothing was changed. recording.sound has to wait until the recording is stopped.".into());
        }
        if new.virtual_camera && !old.virtual_camera && self.virtual_camera.setup != Setup::Ready {
            return Err(
                "Nothing was changed. The virtual camera is not set up. That takes the person's permission: they \
                        press Set up virtual camera under Camera and apps in GlowCam."
                    .into(),
            );
        }
        let starting = wanted.starts_with_windows != now.starts_with_windows;
        if starting && self.is_trial() {
            return Err("Nothing was changed. A demo cannot start with Windows.".into());
        }
        if new.backdrop != old.backdrop
            && let Some(path) = &new.backdrop
        {
            options::check_picture(path).map_err(|e| format!("Nothing was changed. {e}"))?;
            self.load_backdrop(path);
        }
        if starting {
            settings::start_with_windows(wanted.starts_with_windows)
                .map_err(|e| format!("Nothing was changed. Windows did not allow program.start_with_windows: {e}"))?;
            self.starts_with_windows = settings::starts_with_windows();
        }

        let other_camera = new.camera != old.camera;
        let other_apps = (new.virtual_camera, new.copies) != (old.virtual_camera, old.copies);
        self.look = new.look;
        self.settings = new;
        if other_apps && self.virtual_camera.setup == Setup::Ready {
            self.virtual_camera.switch(self.copies());
        }
        if other_camera && self.camera.is_some() {
            self.open_camera();
        }
        for command in wanted.commands {
            self.control(command);
        }

        // The cameras are not known while another one is starting, so what was known before is used.
        let controls = if other_camera { Vec::new() } else { self.around().controls };
        let all = options::list(&self.wanted(), &Around { controls, ..around }, None)?;
        let mut told: Map<String, Value> =
            changes.keys().filter_map(|name| Some((name.clone(), all.get(name)?["value"].clone()))).collect();
        if !self.look.on && changes.keys().any(|name| name.starts_with("look.") && name != "look.filters_on") {
            told.insert("note".into(), json!("look.filters_on is false, so the filters do not show."));
        }
        Ok(pretty(&Value::Object(told)))
    }

    fn look_names(&self) -> impl Iterator<Item = &str> {
        BUILT_IN.iter().map(|(name, _)| *name).chain(self.settings.presets.iter().map(|p| p.name.as_str()))
    }

    /// Two own looks may differ only in capitals, so the exact name goes first.
    fn find_look(&self, name: &str) -> Result<usize, String> {
        let exact = self.look_names().position(|n| n == name);
        exact.or_else(|| self.look_names().position(|n| n.eq_ignore_ascii_case(name))).ok_or_else(|| {
            format!("There is no look {name}. There are {}.", self.look_names().collect::<Vec<_>>().join(", "))
        })
    }

    /// The look in use, if it is one of those with a name.
    fn wearing(&self) -> Option<&str> {
        let place = (0..self.look_names().count()).find(|i| self.wears(*i))?;
        self.look_names().nth(place)
    }

    fn now_wearing(&self) -> String {
        format!("The look is {} now.", self.wearing().unwrap_or("changed"))
    }

    fn status(&mut self) -> Value {
        let around = self.around();
        let using = self.camera.as_ref().map(|c| c.shared.using.lock().unwrap().clone());
        let problem = self.camera.as_ref().map(|c| c.shared.status.lock().unwrap().clone()).unwrap_or_default();
        let virtual_problem = self.virtual_camera.problem.lock().unwrap().clone();
        let mut problems = vec![self.save_problem.clone(), self.backdrop_problem.clone(), virtual_problem];
        if self.keys_taken && self.settings.hotkeys {
            problems.push("Another program already uses some of the hotkeys.".into());
        }
        if let Some(recording) = self.recording() {
            problems.push(recording.trouble.lock().unwrap().clone());
            if self.settings.mic != Mic::Off && errand::is_silent(recording) {
                problems.push("The microphone is silent. It may be muted.".into());
            }
        }
        problems.retain(|p| !p.is_empty());
        let on = self.virtual_camera.count();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "demo": self.is_trial(),
            "window": if self.is_hidden() { "closed, with an icon beside the clock" } else { "open" },
            "webcam": {
                "on": self.camera.is_some(),
                "using": around.cameras.iter().find(|(_, id)| Some(id) == using.as_ref()).map(|(name, _)| name),
                "message": problem,
                "fps": self.state.fps.round(),
                "face_found": self.state.presence > 0.5,
            },
            "looks": {
                "using": self.wearing(),
                "built_in": BUILT_IN.map(|(name, _)| name),
                "own": self.settings.presets.iter().map(|p| &p.name).collect::<Vec<_>>(),
            },
            "recording": {
                "on": self.recording().is_some(),
                "seconds": self.recording().map(errand::seconds),
            },
            "virtual_camera": {
                "set_up": self.virtual_camera.setup == Setup::Ready,
                "on": (0..on).map(camera_name).collect::<Vec<_>>(),
                "used_by_an_app": self.virtual_camera.is_watched(),
            },
            "problems": problems,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_either_done_or_given_up() {
        let (reply, _answer) = channel();
        let call = Call { tool: String::new(), args: Value::Null, reply, claimed: Arc::default() };
        assert!(call.claim());
        assert!(!call.claim(), "only once");
    }

    #[test]
    fn tokens_are_long_and_never_the_same() {
        let (one, two) = (new_token(), new_token());
        assert!(one.len() == 32 && one != two, "{one} {two}");
    }

    /// Fails when a tool is listed that the app does not carry out.
    #[test]
    fn every_tool_is_carried_out() {
        let here = include_str!("remote.rs");
        for tool in mcp::tools() {
            let name = tool["name"].as_str().unwrap();
            assert!(here.matches(&format!("\"{name}\"")).count() >= 1, "{name}");
        }
    }
}
