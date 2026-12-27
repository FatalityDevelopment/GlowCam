# GlowCam

A webcam studio for Windows: live face filters and camera controls, all on your own PC. Written in Rust.

## Works now
- Live preview with the camera's own controls (exposure, white balance and so on)
- Smooth motion: keeps 30 fps in a dim room
- Filters on the graphics card: skin smoothing, face light, glow, warmth, contrast
- Before / after divider, mirror, and a view of what counts as skin

## Face tracking
Uses [YuNet](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet), a small MIT-licensed
model built into the app. It runs on the processor on its own thread, so it never holds up the picture.

## Run
```
cargo run --release                # the app
cargo run --release -- --demo      # a drawn face instead of the camera
cargo run --release -- --selftest  # camera and speed numbers, written to glowcam-selftest.txt
cargo test --release
```

## Next
1. Eyes, teeth and makeup
2. Background blur and replacement
3. A virtual camera, so Zoom and Discord can use the picture
