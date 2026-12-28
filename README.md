# GlowCam

A webcam studio for Windows: live face filters and camera controls, all on your own PC. Written in Rust.

## Works now
- Live preview with the camera's own controls (exposure, white balance and so on)
- Smooth motion: keeps 30 fps in a dim room
- Background: blur it, make it one colour, or put your own JPG or PNG behind you
- Filters on the graphics card: skin smoothing, spot removal, brighter eyes, whiter teeth, face light, glow, warmth, contrast
- Before / after divider, mirror, and a view of what counts as skin

## Models
Both are built into the app and run on your own processor. No picture leaves the PC.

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
cargo test --release -- --ignored --nocapture  # speed, and sample pictures in target/looks
                                   # set GLOWCAM_PHOTO to a photo's path to try the filters on it
```

## Next
1. A virtual camera, so Zoom and Discord can use the picture
2. Makeup
