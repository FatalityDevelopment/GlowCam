# GlowCam

A webcam studio for Windows: live face filters, camera controls and background effects, all on your own PC. Written in
Rust.

![GlowCam's window: a drawn portrait, without filters on the left of a divider and with them on the right](docs/glowcam.webp)

The person in the picture is drawn (`docs/portrait.svg`), and GlowCam's filters are at work on the right half.

## What it does

- **Looks**: Natural, Soft, Studio and Glam, and your own, saved under a name. A look of your own brings its background.
- **Skin**: smoothing that keeps as much texture as you like, spot removal, and a tan for your face, neck, ears and arms
  that leaves hair, eyes, teeth and the room alone.
- **Eyes, teeth and makeup**: brighter eyes, whiter teeth, and lipstick, blush and eye colour that follow your face. Also
  bigger eyes and a slimmer face, off to begin with.
- **Light and colour**: Auto light evens out a dark or yellow room, Less grain cleans up a dim picture. Face light, glow,
  warmth and contrast.
- **Background**: blur it, make it one colour, or put your own JPG or PNG behind you.
- **View**: Auto framing zooms in on you and follows, mirror, a before / after divider, and a view of what counts as skin.
- **Camera controls**: what your webcam has of exposure, brightness, contrast, white balance, hue, backlight, focus, zoom,
  pan and tilt, remembered for each camera. Smooth motion keeps the video at full speed in a dim room, and comes on by
  itself when the webcam slows down.
- **Photos and videos** with sound, with your look and background in them. Recording goes on while Windows is locked, the
  window is closed or the screen is off, and the icon beside the clock is red meanwhile.
- **A virtual camera**, so Zoom, Discord and other apps can use the picture, and a webcam splitter: up to four GlowCam
  cameras, so several apps can use your webcam at the same time.
- **Beside the clock**: it can keep running when closed, with the webcam off until an app uses it, and start with Windows.
- **Hotkeys in every app**: Ctrl+Alt+1 to 9 for looks, F for filters, B for blur, P for a photo, R to start or stop
  recording.
- **An MCP server**, so an AI agent can change any setting, take photos and record.

## Build and start

Windows and a current Rust are all it takes. The virtual camera needs Windows 11.

```powershell
cargo run --release
```

The program is `target\release\glowcam.exe`, and `glowcam_vcam.dll` beside it is the virtual camera. These go after
`cargo run --release --`, or after `glowcam.exe`:

| Option | |
| --- | --- |
| `--hidden` | start as an icon beside the clock |
| `--blur` | start with the background blurred |
| `--demo` | a drawn face instead of the webcam |
| `--picture docs\portrait.jpg` | a JPG or PNG instead of the webcam, looked at like a webcam's picture, with camera controls that only pretend |
| `--selftest` | camera and speed numbers, written to `glowcam-selftest.txt`. Add `--quick` to leave the camera's settings alone |
| `mcp` | the MCP server, see below |

`--demo` and `--picture` never open the webcam, and neither read nor change your settings.

## With an AI agent

`glowcam.exe mcp` is an MCP server on standard input and output. It changes the settings of the GlowCam that is open, and
the window follows at once. When none is open it starts one beside the clock, where the webcam stays off until an app
uses it. For Claude Code:

```powershell
claude mcp add glowcam -- C:\path\to\glowcam.exe mcp
```

| Tool | |
| --- | --- |
| `settings_list` | every setting with its value, what it may be and what it does, or one `group` of them |
| `settings_set` | changes one or more settings. If one value is wrong, it says which and changes nothing |
| `status` | the window, the webcam, its speed and whether a face is found, the looks, recording, the virtual camera, problems |
| `look_use`, `look_save`, `look_delete` | the looks. A look that is there is only saved over with `replace` |
| `photo_take` | takes a photo and says where it is saved |
| `recording_start`, `recording_stop` | records a video, with sound unless `recording.sound` is `off`, and says where it is saved |
| `camera_reset` | the webcam's controls back to how it came |
| `camera_refresh` | looks for webcams again |

The settings are in groups:

| Group | Settings |
| --- | --- |
| `look.` | `filters_on`, `smoothing`, `texture`, `spots`, `tan`, `eyes`, `teeth`, `lipstick`, `lipstick_colour`, `blush`, `blush_colour`, `eye_tint`, `eye_tint_colour`, `bigger_eyes`, `slimmer_face`, `auto_light`, `less_grain`, `face_light`, `glow`, `warmth`, `contrast` |
| `background.` | `mode`, `blur`, `colour`, `picture` |
| `view.` | `auto_framing`, `framing_closeness`, `mirror`, `before_after`, `divider`, `skin_mask` |
| `recording.` | `photo_timer`, `sound`, `folder` |
| `apps.` | `virtual_camera`, `webcam_splitter` |
| `camera.` | `device`, `exposure`, `brightness`, `contrast`, `white_balance`, `hue`, `backlight`, `focus`, `zoom`, `pan`, `tilt`, `smooth_motion` |
| `program.` | `keep_running`, `start_with_windows`, `hotkeys` |

Sliders are in percent, as in the window, and colours are `"#RRGGBB"`. Camera controls can be changed while the webcam is
on, and only those it has.

Taking a photo or recording turns the webcam on if it is off, so the server tells the agent to do it only when you ask, and
the icon beside the clock is red while recording. Photos and videos go into your folder: no tool returns the picture
itself. Setting up or removing the virtual camera is left to you, as Windows asks your permission.

GlowCam listens on this PC only (127.0.0.1), and
`%APPDATA%\GlowCam\settings.mcp.json` has its port and a token that is new each time it starts. To try the server without a
webcam, add `--demo` or `--picture` and a file after `mcp`.

## Virtual camera

Needs Windows 11. Press **Set up virtual camera** in the app and allow it when Windows asks. This copies one file to
`C:\Program Files\GlowCam` and registers it. **Remove** in the app undoes both. Then pick GlowCam as the camera in
Zoom or Discord, while GlowCam is running.

- Windows gives a camera to one app at a time. Under **Webcam splitter** you choose how many GlowCams there are: GlowCam,
  GlowCam 2 and so on. Pick a different one in each app. They all show the same picture
- Other apps get the picture unmirrored, 1280x720 at 30 fps
- Pictures are only sent while an app is using the camera, through memory and never through a file
- If a background is chosen but you cannot be found, everything is blurred or covered, so the room does not show
- When GlowCam closes, others see plain grey instead of a frozen picture

## Recordings

Saved in `Videos\GlowCam` unless you choose another folder, as MP4 (H.264 and AAC, 1280x720 at 30 fps), about 2.3 GB an
hour. The file is written in short complete parts, so a crash costs the last moment and not the recording. It stops by
itself while there is still 500 MB free. The PC is kept awake meanwhile, but closing a laptop's lid can still put it to sleep.

The picture is made on a thread of its own (`studio.rs`), so it does not depend on the window being drawn.

## Models

All three are built into the app and run on your own processor, with the AI engine that comes with Windows. No picture
leaves the PC. The engine is held to one thread: by default it keeps every core busy for almost no gain.

The face is found by [YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet), a small MIT-licensed
model. The background is found by Google's
[MediaPipe selfie model](https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape), under the
Apache 2.0 licence. It gives a rough outline, and the graphics card redraws the edge from the picture.

Lips, eyes and irises are found by Google's
[MediaPipe Face Mesh V2](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Face%20Mesh%20V2.pdf),
Apache 2.0, in this [ONNX conversion](https://huggingface.co/naklitechie/face-landmarks-onnx). It says where things are on
a face, not whose face it is. It runs for every picture while makeup is on and less often otherwise.

Auto light goes by the room, never by the face, so it does not push anyone's skin towards a "right" colour.

## Settings

They are kept in `%APPDATA%\GlowCam\settings.json`, saved a second after each change. Set `GLOWCAM_SETTINGS` to another path
to run a test copy that leaves them alone.

## The code

- `src/app.rs`, `sidebar.rs`, `tray.rs`: the window, its controls, and the icon beside the clock.
- `src/camera.rs`: the webcam and its controls. `studio.rs` makes the picture, `filter.rs` and `filter.wgsl` on the graphics
  card.
- `src/detect.rs`, `mesh.rs`, `segment.rs`: finding the face, its parts and the background.
- `src/record.rs`, `sound.rs`: photos, videos and the microphone. `errand.rs` has those an agent asked for.
- `src/options.rs`: every setting by name. `mcp.rs` is the MCP server and `remote.rs` the app's side of it. Tests fail when
  the window or the settings file has something that is not in `options.rs`.
- `link` is the memory the app shares with the virtual camera, and `vcam` is the camera that Windows loads.

```powershell
cargo fmt --all --check; cargo clippy --release --workspace --all-targets -- -D warnings; cargo test --release --workspace
cargo run --release -p glowcam-vcam --example watch   # receive the picture; add `device` to use the installed camera
cargo test --release -- --ignored --nocapture         # speed, and sample pictures in target/looks
```

Set `GLOWCAM_PHOTO` to a photo's path for the last one to try the filters on it.

## Next

1. Glasses, hats and other stickers

## Licence

GlowCam itself has no licence file yet. The three models built into it have their own licences, in `models`.
