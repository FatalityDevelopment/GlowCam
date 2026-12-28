# GlowCam

A webcam studio for Windows: live face filters and camera controls, all on your own PC. Written in Rust.

## Works now
- Live preview with the camera's own controls (exposure, white balance and so on)
- Your settings, your own looks and each camera's controls are remembered
- Runs beside the clock if you like, with the webcam off until an app uses it, and can start with Windows
- Photos and videos with sound, with your look and background in them. Recording goes on while Windows is locked, the
  window is closed or the screen is off, and the icon beside the clock is red meanwhile
- Webcam splitter: up to four GlowCam cameras, so several apps can use your webcam at the same time
- Hotkeys in every app: Ctrl+Alt+1 to 9 for looks, F for filters, B for blur, P for a photo, R to start or stop recording
- Makeup that follows your face: lipstick, blush and eye colour. Also bigger eyes and a slimmer face, off to begin with
- A tan for your face, neck, ears and arms that leaves hair, eyes, teeth and the room alone
- Auto light evens out a dark or yellow room, Less grain cleans up a dim picture, and Auto framing follows you
- Smooth motion: keeps 30 fps in a dim room, and comes on by itself when the webcam slows down
- Background: blur it, make it one colour, or put your own JPG or PNG behind you
- Filters on the graphics card: skin smoothing, spot removal, brighter eyes, whiter teeth, face light, glow, warmth, contrast
- A virtual camera, so Zoom, Discord and other apps can use the picture
- Before / after divider, mirror, and a view of what counts as skin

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

`link` is the memory both sides share, and `vcam` is the camera that Windows loads.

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
They are kept in `%APPDATA%\GlowCam\settings.json`. Set `GLOWCAM_SETTINGS` to another path to run a test copy that leaves
them alone.

## Run
```
cargo run --release                # the app
cargo run --release -- --demo      # a drawn face instead of the camera
cargo run --release -- --blur      # start with the background blurred
cargo run --release -- --hidden    # start as an icon beside the clock
cargo run --release -- --selftest  # camera and speed numbers, written to glowcam-selftest.txt
                                   # add --quick to leave the camera's settings alone
cargo test --release
cargo run --release -p glowcam-vcam --example watch  # receive the picture; add `device` to use the installed camera
cargo test --release -- --ignored --nocapture  # speed, and sample pictures in target/looks
                                   # set GLOWCAM_PHOTO to a photo's path to try the filters on it
```

## Next
1. Glasses, hats and other stickers
