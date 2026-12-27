# GlowCam

A webcam studio for Windows: live face filters and camera controls, all on your own PC. Written in Rust.

## Works now
- Live preview with the camera's own controls (exposure, white balance and so on)
- Smooth motion: keeps 30 fps in a dim room
- Filters on the graphics card: skin smoothing, face light, glow, warmth, contrast
- Before / after divider, mirror, and a view of what counts as skin

## Known problem
Skin smoothing and face light need to know where the face is. Windows' built-in face tracker fails
on some PCs (error 0x80004005), and those two filters stay off there. A face model of our own is next.

## Run
```
cargo run --release                # the app
cargo run --release -- --demo      # a drawn face instead of the camera
cargo run --release -- --selftest  # camera and speed numbers, written to glowcam-selftest.txt
cargo test --release
```

## Next
1. Our own face model, then eyes, teeth and makeup
2. Background blur and replacement
3. A virtual camera, so Zoom and Discord can use the picture
