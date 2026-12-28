# GlowCam

A webcam studio for Windows: live face filters and camera controls, all on your own PC. Written in Rust.

## Works now
- Live preview with the camera's own controls (exposure, white balance and so on)
- Smooth motion: keeps 30 fps in a dim room, and comes on by itself when the webcam slows down
- Background: blur it, make it one colour, or put your own JPG or PNG behind you
- Filters on the graphics card: skin smoothing, spot removal, brighter eyes, whiter teeth, face light, glow, warmth, contrast
- A virtual camera, so Zoom, Discord and other apps can use the picture
- Before / after divider, mirror, and a view of what counts as skin

## Virtual camera
Needs Windows 11. Press **Set up virtual camera** in the app and allow it when Windows asks. This copies one file to
`C:\Program Files\GlowCam` and registers it. **Remove** in the app undoes both. Then pick GlowCam as the camera in
Zoom or Discord, while GlowCam is running.

- Other apps get the picture unmirrored, 1280x720 at 30 fps
- Pictures are only sent while an app is using the camera, through memory and never through a file
- If a background is chosen but you cannot be found, everything is blurred or covered, so the room does not show
- When GlowCam closes, others see plain grey instead of a frozen picture

`link` is the memory both sides share, and `vcam` is the camera that Windows loads.

## Models
Both are built into the app and run on your own processor, with the AI engine that comes with Windows. No picture
leaves the PC. The engine is held to one thread: by default it keeps every core busy for almost no gain.

The face is found by [YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet), a small MIT-licensed
model. The background is found by Google's
[MediaPipe selfie model](https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape), under the
Apache 2.0 licence. It gives a rough outline, and the graphics card redraws the edge from the picture.

## Run
```
cargo run --release                # the app
cargo run --release -- --demo      # a drawn face instead of the camera
cargo run --release -- --selftest  # camera and speed numbers, written to glowcam-selftest.txt
                                   # add --quick to leave the camera's settings alone
cargo test --release
cargo run --release -p glowcam-vcam --example watch  # receive the picture; add `device` to use the installed camera
cargo test --release -- --ignored --nocapture  # speed, and sample pictures in target/looks
                                   # set GLOWCAM_PHOTO to a photo's path to try the filters on it
```

## Next
1. Makeup
