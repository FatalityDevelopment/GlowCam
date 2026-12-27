# GlowCam

A webcam studio for Windows: live face filters and camera controls, all on your own PC. Written in Rust.

## Works now
- Live preview with the camera's own controls (exposure, white balance and so on)
- Smooth motion: keeps 30 fps in a dim room
- Filters on the graphics card: skin smoothing, spot removal, brighter eyes, whiter teeth, face light, glow, warmth, contrast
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
cargo test --release -- --ignored --nocapture  # speed, and sample pictures in target/looks
```

## Next
1. Finding the person, so the background can be blurred, coloured or replaced on the real camera
   (the drawing part is done; try it with `--demo`)
2. Makeup
3. A virtual camera, so Zoom and Discord can use the picture
