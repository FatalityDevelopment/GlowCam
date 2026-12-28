//! `glowcam mcp`: the MCP server an AI agent such as Claude Code starts. It speaks MCP on standard
//! input and output, a line of JSON-RPC at a time, and passes each call on to the GlowCam that is open
//! (`remote.rs`) over this PC's own loopback address. No tool returns a picture: photos and videos
//! only go into files.

use crate::app::Start;
use crate::{options, settings};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long GlowCam may take to open, and to answer.
const START: Duration = Duration::from_secs(30);
const ANSWER: Duration = Duration::from_secs(90);
const LONGEST_ANSWER: u64 = 4 << 20;

const INSTRUCTIONS: &str = "Controls GlowCam, the webcam studio on this PC. Changes show at once in its window and in \
    the apps that use its camera, and are remembered like changes made by hand. Start with settings_list: it has every \
    setting's name, value and range. Sliders are in percent and colours are \"#RRGGBB\". The filters do nothing while \
    look.filters_on is false. Camera controls are there only while the webcam is on, and differ from one webcam to \
    another. photo_take and recording_start film the person and turn the webcam on if it is off, \
    so use them only when the person asks for it. They save a file and return where it is, not the picture.";

/// Beside the settings, so a copy with settings of its own has its own. A demo never gets in the
/// way of the real one.
fn info_file(trial: bool) -> Option<PathBuf> {
    Some(settings::file()?.with_extension(if trial { "demo-mcp.json" } else { "mcp.json" }))
}

/// Writes down where this GlowCam listens and the word it wants to hear.
pub fn remember(trial: bool, port: u16, token: &str) -> io::Result<()> {
    let file = info_file(trial).ok_or(io::ErrorKind::NotFound)?;
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(file, json!({ "port": port, "token": token, "pid": std::process::id() }).to_string())
}

/// GlowCam closes. The file stays if another one has written it since.
pub fn forget(trial: bool) {
    let Some(file) = info_file(trial) else { return };
    if read_info(&file).is_some_and(|i| i["pid"] == std::process::id()) {
        let _ = std::fs::remove_file(file);
    }
}

fn read_info(file: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

type Line = (TcpStream, String);

/// A connection to the GlowCam that is open, and its token.
fn connect(trial: bool) -> Option<Line> {
    let info = read_info(&info_file(trial)?)?;
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, u16::try_from(info["port"].as_u64()?).ok()?));
    let stream = TcpStream::connect_timeout(&at, Duration::from_secs(2)).ok()?;
    Some((stream, info["token"].as_str()?.to_owned()))
}

/// Opens GlowCam beside the clock, where the webcam stays off until it is needed.
fn open(trial: bool, args: &[String]) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command.args(args);
    if !trial {
        command.arg("--hidden");
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().map_err(|e| format!("GlowCam could not be opened: {e}"))
}

fn connect_or_open(trial: bool, args: &[String]) -> Result<Line, String> {
    if let Some(line) = connect(trial) {
        return Ok(line);
    }
    let mut glowcam = open(trial, args)?;
    let (began, mut closed) = (Instant::now(), None);
    while began.elapsed() < START {
        std::thread::sleep(Duration::from_millis(200));
        if let Some(line) = connect(trial) {
            return Ok(line);
        }
        if closed.is_none() && glowcam.try_wait().is_ok_and(|end| end.is_some()) {
            closed = Some(Instant::now());
        }
        // It closes itself when there is one already, which may still be starting.
        if closed.is_some_and(|at: Instant| at.elapsed() > Duration::from_secs(5)) {
            return Err("GlowCam is open but does not answer. If it is an older version, close it from the icon \
                        beside the clock and try again."
                .into());
        }
    }
    Err("GlowCam was started but does not answer.".into())
}

/// Has the open GlowCam carry out one call.
fn ask((stream, token): Line, tool: &str, args: &Value) -> Result<String, String> {
    let _ = stream.set_read_timeout(Some(ANSWER));
    let call = json!({ "token": token, "tool": tool, "args": args });
    writeln!(&stream, "{call}").map_err(|_| "GlowCam closed the connection.")?;
    let mut line = String::new();
    let read = BufReader::new((&stream).take(LONGEST_ANSWER)).read_line(&mut line);
    read.map_err(|e| format!("GlowCam did not answer: {e}"))?;
    let answer: Value = serde_json::from_str(&line).map_err(|_| "GlowCam closed before it answered.")?;
    let text = |of: &str| answer[of].as_str().map(str::to_owned);
    match text("done") {
        Some(done) => Ok(done),
        None => Err(text("problem").unwrap_or_else(|| "GlowCam gave an answer that makes no sense.".into())),
    }
}

/// The tools, as MCP lists them.
pub fn tools() -> Vec<Value> {
    let tool = |name: &str, about: &str, properties: Value, required: &[&str], hints: Value| {
        json!({
            "name": name,
            "description": about,
            "inputSchema": {
                "type": "object", "properties": properties, "required": required, "additionalProperties": false,
            },
            "annotations": hints,
        })
    };
    let look = |about: &str| json!({ "type": "string", "description": about });
    let reads = json!({ "readOnlyHint": true, "openWorldHint": false });
    let changes = json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false });
    let deletes = json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false });
    vec![
        tool(
            "photo_take",
            "Takes a photo with the look and background as they are, turning the webcam on if needed, and returns where it \
             is saved. Waits three seconds first if recording.photo_timer is on. Only when the person asks for a photo.",
            json!({}),
            &[],
            changes.clone(),
        ),
        tool(
            "recording_start",
            "Starts recording a video, turning the webcam on if needed, with sound unless recording.sound is \"off\". It goes \
             on until recording_stop. Only when the person asks for it.",
            json!({}),
            &[],
            changes.clone(),
        ),
        tool(
            "recording_stop",
            "Stops the recording, whoever started it, and returns where the video is saved and how long it is.",
            json!({}),
            &[],
            changes.clone(),
        ),
        tool(
            "settings_list",
            "Every setting of GlowCam with its value now, what it may be and what it does. Pass a group for only that one.",
            json!({ "group": { "type": "string", "enum": options::groups() } }),
            &[],
            reads.clone(),
        ),
        tool(
            "settings_set",
            "Changes one or more settings at once and returns their new values. If one value is wrong, nothing changes.",
            json!({ "settings": options::schema() }),
            &["settings"],
            changes.clone(),
        ),
        tool(
            "status",
            "How GlowCam is doing: its window, the webcam and its speed, whether a face is found, recording, the virtual \
             camera, the looks there are, and any problem it shows.",
            json!({}),
            &[],
            reads,
        ),
        tool(
            "look_use",
            "Switches to a look, built in or the person's own. status has their names.",
            json!({ "name": look("The look's name, such as Natural.") }),
            &["name"],
            changes.clone(),
        ),
        tool(
            "look_save",
            "Saves the look and background as they are now under a name of the person's own.",
            json!({
                "name": look("Up to 24 characters, and not the name of a built-in look."),
                "replace": { "type": "boolean", "description": "Needed to save over a look that is there already." },
            }),
            &["name"],
            deletes.clone(),
        ),
        tool(
            "look_delete",
            "Deletes one of the person's own looks for good.",
            json!({ "name": look("The look's name.") }),
            &["name"],
            deletes,
        ),
        tool(
            "camera_reset",
            "Puts all controls of the webcam in use, such as exposure, back to how it came.",
            json!({}),
            &[],
            changes.clone(),
        ),
        tool(
            "camera_refresh",
            "Looks for webcams again and restarts the one in use, as after plugging one in. Only while the webcam is on.",
            json!({}),
            &[],
            changes,
        ),
    ]
}

/// Answers one message, or nothing if it wants no answer. `call` runs a tool.
fn handle(message: &Value, call: impl Fn(&str, &Value) -> Result<String, String>) -> Option<Value> {
    let id = message.get("id")?;
    let params = &message["params"];
    let reply = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    let error = |code: i32, text: String| {
        Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } }))
    };
    match message["method"].as_str().unwrap_or_default() {
        "initialize" => reply(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "glowcam", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })),
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !tools().iter().any(|t| t["name"] == name) {
                return error(-32602, format!("There is no tool {name}."));
            }
            let none = json!({});
            let answer = call(name, params.get("arguments").unwrap_or(&none));
            let is_error = answer.is_err();
            let text = answer.unwrap_or_else(|problem| problem);
            reply(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        method => error(-32601, format!("There is no method {method}.")),
    }
}

/// Serves until the agent closes standard input. `args` are for the GlowCam this may have to open.
pub fn serve(start: &Start, args: &[String]) {
    let trial = start.is_trial();
    let mut out = io::stdout();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
        let answer = handle(&message, |tool, asked| ask(connect_or_open(trial, args)?, tool, asked));
        if let Some(answer) = answer {
            let sent = writeln!(out, "{answer}").and_then(|()| out.flush());
            if sent.is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote;

    fn send(method: &str, params: Value) -> Value {
        let call = |tool: &str, args: &Value| match tool {
            "settings_list" => Ok(format!("{args}")),
            _ => Err("It is closed.".into()),
        };
        handle(&json!({ "id": 1, "method": method, "params": params }), call).unwrap()
    }

    #[test]
    fn says_what_it_can_do_and_answers_calls() {
        let hello = send("initialize", json!({ "protocolVersion": "2025-06-18" }));
        assert_eq!(hello["result"]["serverInfo"]["name"], "glowcam");
        assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
        let good = send("tools/call", json!({ "name": "settings_list", "arguments": { "group": "look" } }));
        assert_eq!(good["result"]["content"][0]["text"], r#"{"group":"look"}"#);
        assert_eq!(good["result"]["isError"], false);
        let bad = send("tools/call", json!({ "name": "status" }));
        assert_eq!(
            (&bad["result"]["isError"], &bad["result"]["content"][0]["text"]),
            (&json!(true), &json!("It is closed."))
        );
        assert_eq!(send("tools/call", json!({ "name": "nope" }))["error"]["code"], -32602);
        assert_eq!(send("nope", json!({}))["error"]["code"], -32601);
        assert!(handle(&json!({ "method": "notifications/initialized" }), |_, _| Ok(String::new())).is_none());
    }

    #[test]
    fn no_tool_returns_a_picture() {
        let answer = send("tools/call", json!({ "name": "settings_list" }));
        let content = answer["result"]["content"].as_array().unwrap();
        assert!(content.iter().all(|c| c["type"] == "text"));
        for tool in tools() {
            let name = tool["name"].as_str().unwrap();
            assert!(!["screenshot", "picture", "frame", "see"].iter().any(|w| name.contains(w)), "{name}");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        }
    }

    #[test]
    fn a_call_needs_the_token_and_gets_its_answer() {
        let (port, calls) = remote::listen("secret".into(), || {}).unwrap();
        let app = std::thread::spawn(move || {
            let call = calls.recv().unwrap();
            assert!(call.claim());
            assert_eq!((call.tool.as_str(), &call.args["a"]), ("status", &json!(1)));
            call.answer(Ok("two\nlines".into()));
            calls.recv().is_err()
        });
        let line = |token: &str| (TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap(), token.to_owned());
        assert!(ask(line("guess"), "status", &json!({})).unwrap_err().contains("token"));
        assert_eq!(ask(line("secret"), "status", &json!({ "a": 1 })).unwrap(), "two\nlines");
        drop(app);
    }
}
