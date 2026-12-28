//! A drawn stand-in for the webcam, so the look can be worked on and tested without a person.

use crate::camera::Frame;
use crate::face::{FaceBox, Found, Points, Sighting};

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
const FACE: FaceBox = FaceBox { x: 490.0, y: 205.0, w: 300.0, h: 350.0 };

pub const POINTS: Points = [[575.0, 300.0], [705.0, 300.0], [640.0, 385.0], [594.0, 455.0], [686.0, 455.0]];

/// Patches the tests measure: left, top, right, bottom.
#[cfg(test)]
pub const CHEEK: [u32; 4] = [530, 370, 580, 410];
#[cfg(test)]
pub const EYE_WHITE: [u32; 4] = [552, 297, 560, 303];
#[cfg(test)]
pub const TEETH: [u32; 4] = [622, 452, 658, 458];
#[cfg(test)]
pub const LIP: [u32; 4] = [630, 463, 650, 467];
#[cfg(test)]
pub const SPOT: [u32; 4] = [557, 387, 563, 393];
#[cfg(test)]
pub const SHIRT: [u32; 4] = [600, 660, 680, 710];
#[cfg(test)]
pub const WALL: [u32; 4] = [60, 60, 200, 200];
#[cfg(test)]
pub const EYE: [u32; 4] = [552, 296, 598, 304];

/// Without a face map, as when only the detector has seen it.
#[cfg(test)]
pub fn sighting() -> Sighting {
    Sighting::new(&frame(0), Found { face: FACE, points: POINTS }, None)
}

/// The drawn face with its face map, as the real models see it.
pub fn mapped() -> Sighting {
    let (frame, found) = (frame(0), Found { face: FACE, points: POINTS });
    let map = crate::mesh::Mapper::new().and_then(|mut m| m.start(&frame, &found)).ok().flatten();
    Sighting::new(&frame, found, map)
}

/// Who is person and who is background, at the size a background model would give: 255 is person.
pub fn person() -> (u32, u32, Vec<u8>) {
    let (w, h) = (256, 144);
    let at = |i: u32| {
        let (x, y) = ((i % w) as f32 * 5.0 + 2.5, (i / w) as f32 * 5.0 + 2.5);
        let neck = (565.0..715.0).contains(&x) && (500.0..640.0).contains(&y);
        let body = oval(x, y, 640.0, 330.0, 195.0, 235.0) < 1.0 || oval(x, y, 640.0, 860.0, 360.0, 250.0) < 1.0;
        if neck || body { 255 } else { 0 }
    };
    (w, h, (0..w * h).map(at).collect())
}

pub fn frame(seq: u64) -> Frame {
    let mut data = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    let mut seed = 0x9E37_79B9_u32;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed >> 24) as f32 / 255.0 - 0.5;
            let [r, g, b] = pixel(x as f32, y as f32, noise);
            data.extend([b, g, r, 255.0].map(|v: f32| v.clamp(0.0, 255.0) as u8));
        }
    }
    Frame { width: WIDTH, height: HEIGHT, data, seq, time: 0 }
}

fn oval(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    (((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2)).sqrt()
}

fn pixel(x: f32, y: f32, noise: f32) -> [f32; 3] {
    let grain = |c: [f32; 3], amount: f32| c.map(|v| v + noise * amount);
    for side in [-1.0, 1.0] {
        let ex = 640.0 + side * 65.0;
        if oval(x, y, ex, 300.0, 11.0, 11.0) < 1.0 {
            return [45.0, 30.0, 25.0];
        }
        if oval(x, y, ex, 300.0, 30.0, 14.0) < 1.0 {
            return [235.0, 232.0, 228.0];
        }
        if oval(x, y, ex, 266.0, 38.0, 6.0) < 1.0 {
            return grain([70.0, 48.0, 38.0], 14.0);
        }
    }
    if oval(x, y, 640.0, 455.0, 32.0, 6.0) < 1.0 {
        return grain([214.0, 200.0, 164.0], 6.0);
    }
    if oval(x, y, 640.0, 455.0, 46.0, 15.0) < 1.0 {
        return grain([176.0, 84.0, 88.0], 8.0);
    }
    let head = oval(x, y, 640.0, 350.0, 158.0, 205.0);
    let neck = (565.0..715.0).contains(&x) && (500.0..640.0).contains(&y);
    if (head < 1.0 && y > 215.0) || (neck && head >= 1.0) {
        let shade = 1.0 - 0.18 * ((x - 600.0) / 160.0).powi(2) - if neck && head >= 1.0 { 0.15 } else { 0.0 };
        let spots = [(560.0, 390.0, 6.0), (715.0, 380.0, 5.0), (610.0, 238.0, 5.0), (690.0, 500.0, 7.0)];
        let red = spots.iter().any(|&(sx, sy, r)| oval(x, y, sx, sy, r, r) < 1.0);
        let base = if red { [188.0, 118.0, 102.0] } else { [205.0, 153.0, 128.0] };
        return grain(base.map(|v| v * shade), 26.0);
    }
    if oval(x, y, 640.0, 330.0, 195.0, 235.0) < 1.0 {
        let strand = ((x * 0.6 + y * 0.12).sin() * 10.0) + 4.0;
        return grain([62.0 + strand, 40.0 + strand, 30.0 + strand], 10.0);
    }
    if oval(x, y, 640.0, 860.0, 360.0, 250.0) < 1.0 {
        return grain([52.0, 84.0, 120.0], 10.0);
    }
    let wall = 150.0 - y * 0.05 + if ((x / 160.0) as i32) % 2 == 0 { 8.0 } else { 0.0 };
    grain([wall * 0.92, wall * 0.96, wall], 8.0)
}
