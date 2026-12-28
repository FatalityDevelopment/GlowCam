//! Where the face is and what colour its skin is, steadied between frames.

use crate::camera::Frame;
use crate::mesh::{self, Map};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Left eye, right eye, nose tip, left and right corner of the mouth, as seen in the picture.
pub type Points = [[f32; 2]; 5];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub face: FaceBox,
    pub points: Points,
}

impl Found {
    /// The face map knows all of this more exactly than the detector.
    pub fn from_map(map: &Map) -> Self {
        let middle = |of: &[usize]| {
            [0, 1].map(|k| of.iter().map(|i| map[*i][k]).sum::<f32>() / of.len() as f32)
        };
        let edge = |k: usize, pick: fn(f32, f32) -> f32| map[..468].iter().map(|p| p[k]).reduce(pick).unwrap();
        let (x, y) = (edge(0, f32::min), edge(1, f32::min));
        Self {
            face: FaceBox { x, y, w: edge(0, f32::max) - x, h: edge(1, f32::max) - y },
            points: [middle(&mesh::EYES[0]), middle(&mesh::EYES[1]), map[4], map[61], map[291]],
        }
    }

    pub fn scaled(self, x: f32, y: f32) -> Self {
        let f = self.face;
        Self {
            face: FaceBox { x: f.x * x, y: f.y * y, w: f.w * x, h: f.h * y },
            points: self.points.map(|p| [p[0] * x, p[1] * y]),
        }
    }

    pub fn moved(self, x: f32, y: f32) -> Self {
        let f = self.face;
        Self {
            face: FaceBox { x: f.x + x, y: f.y + y, ..f },
            points: self.points.map(|p| [p[0] + x, p[1] + y]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sighting {
    /// All positions are 0..1 of the picture.
    pub face: FaceBox,
    pub points: Points,
    /// Cb and Cr, 0..1 with 0.5 as neutral, then brightness.
    pub skin: [f32; 3],
    /// Every point of the face map, if it could be made.
    pub map: Option<Map>,
}

impl Sighting {
    /// Part of the way to another sighting.
    pub fn towards(&self, to: &Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let place = |a: [f32; 2], b: [f32; 2]| [mix(a[0], b[0]), mix(a[1], b[1])];
        let (f, g) = (self.face, to.face);
        Self {
            face: FaceBox { x: mix(f.x, g.x), y: mix(f.y, g.y), w: mix(f.w, g.w), h: mix(f.h, g.h) },
            points: std::array::from_fn(|i| place(self.points[i], to.points[i])),
            skin: std::array::from_fn(|i| mix(self.skin[i], to.skin[i])),
            map: match (self.map, to.map) {
                (Some(a), Some(b)) => Some(std::array::from_fn(|i| place(a[i], b[i]))),
                (_, b) => b,
            },
        }
    }

    /// From a face found in pixels of this frame.
    pub fn new(frame: &Frame, found: Found, map: Option<Map>) -> Self {
        let (w, h) = (frame.width, frame.height);
        let Found { face, points } = found.scaled(1.0 / w as f32, 1.0 / h as f32);
        let map = map.map(|m| m.map(|[x, y]| [x / w as f32, y / h as f32]));
        Self { face, points, skin: skin_tone(&frame.data, w, h, found.face), map }
    }
}

/// Middle Cb, Cr and brightness of the cheeks and nose. Measuring the person in front of the camera, rather
/// than using a fixed idea of "skin colour", is what makes this work for every skin tone.
fn skin_tone(bgra: &[u8], width: u32, height: u32, face: FaceBox) -> [f32; 3] {
    let (mut cb, mut cr, mut light) = (Vec::new(), Vec::new(), Vec::new());
    for row in 0..12 {
        for col in 0..16 {
            let x = face.x + face.w * (0.25 + 0.5 * col as f32 / 15.0);
            let y = face.y + face.h * (0.45 + 0.22 * row as f32 / 11.0);
            if x < 0.0 || y < 0.0 || x >= width as f32 || y >= height as f32 {
                continue;
            }
            let i = (y as usize * width as usize + x as usize) * 4;
            let [b, g, r] = [bgra[i], bgra[i + 1], bgra[i + 2]].map(|v| f32::from(v) / 255.0);
            light.push(0.299 * r + 0.587 * g + 0.114 * b);
            cb.push(0.5 - 0.168_736 * r - 0.331_264 * g + 0.5 * b);
            cr.push(0.5 + 0.5 * r - 0.418_688 * g - 0.081_312 * b);
        }
    }
    [median(&mut cb), median(&mut cr), median(&mut light)]
}

fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.5;
    }
    let mid = values.len() / 2;
    *values.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Eases towards each sighting, and fades the effect instead of snapping it on and off.
#[derive(Clone, Copy, Debug, Default)]
pub struct Steady {
    current: Option<Sighting>,
    pub presence: f32,
}

impl Steady {
    pub fn face(&self) -> Option<Sighting> {
        self.current
    }

    pub fn update(&mut self, seen: Option<Sighting>, dt: f32) -> Option<Sighting> {
        let ease = |seconds: f32| 1.0 - (-dt / seconds).exp();
        let goal = if seen.is_some() { 1.0 } else { 0.0 };
        self.presence += (goal - self.presence) * ease(0.15);
        if let Some(new) = seen {
            self.current = Some(match self.current {
                Some(old) if self.presence > 0.05 => {
                    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
                    // Small wobbles are smoothed out; a real move is followed almost at once.
                    let moved = (new.face.x - old.face.x).hypot(new.face.y - old.face.y);
                    let far = moved / new.face.w.max(0.01);
                    let (f, s) = (ease(0.07 / (1.0 + 20.0 * far)), ease(0.5));
                    Sighting {
                        face: FaceBox {
                            x: mix(old.face.x, new.face.x, f),
                            y: mix(old.face.y, new.face.y, f),
                            w: mix(old.face.w, new.face.w, f),
                            h: mix(old.face.h, new.face.h, f),
                        },
                        points: std::array::from_fn(|i| {
                            std::array::from_fn(|k| mix(old.points[i][k], new.points[i][k], f))
                        }),
                        skin: std::array::from_fn(|i| mix(old.skin[i], new.skin[i], s)),
                        // Lips and lids move on their own, so each point is judged by itself.
                        map: match (old.map, new.map) {
                            (Some(was), Some(is)) => Some(std::array::from_fn(|i| {
                                let ([ax, ay], [bx, by]) = (was[i], is[i]);
                                let far = (bx - ax).hypot(by - ay) / new.face.w.max(0.01);
                                let t = ease(0.05 / (1.0 + 120.0 * far));
                                [mix(ax, bx, t), mix(ay, by, t)]
                            })),
                            (_, new) => new,
                        },
                    }
                }
                _ => new,
            });
        }
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Sighting {
        Sighting { face: FaceBox { x, y: 0.2, w: 0.3, h: 0.4 }, points: [[x; 2]; 5], skin: [0.45, 0.6, 0.5], map: None }
    }

    #[test]
    fn follows_without_jumping() {
        let mut s = Steady::default();
        for _ in 0..60 {
            s.update(Some(at(0.2)), 1.0 / 30.0);
        }
        let step = s.update(Some(at(0.3)), 1.0 / 30.0).unwrap().face.x;
        assert!(step > 0.2 && step < 0.3, "moved to {step}");
        for _ in 0..60 {
            s.update(Some(at(0.3)), 1.0 / 30.0);
        }
        assert!((s.update(Some(at(0.3)), 0.03).unwrap().face.x - 0.3).abs() < 0.001);
    }

    #[test]
    fn fades_out_when_the_face_leaves() {
        let mut s = Steady::default();
        for _ in 0..60 {
            s.update(Some(at(0.2)), 1.0 / 30.0);
        }
        assert!(s.presence > 0.95);
        s.update(None, 1.0 / 30.0);
        assert!(s.presence > 0.5, "should fade, not vanish");
        for _ in 0..60 {
            s.update(None, 1.0 / 30.0);
        }
        assert!(s.presence < 0.05);
    }

    #[test]
    fn measures_skin_and_ignores_a_face_off_the_edge() {
        let bgra: Vec<u8> = [60, 90, 140, 255].repeat(100 * 100);
        let face = FaceBox { x: 20.0, y: 20.0, w: 50.0, h: 50.0 };
        let [cb, cr, _] = skin_tone(&bgra, 100, 100, face);
        assert!(cb < 0.5 && cr > 0.5, "{cb} {cr}");
        let outside = FaceBox { x: -500.0, y: -500.0, w: 50.0, h: 50.0 };
        assert_eq!(skin_tone(&bgra, 100, 100, outside), [0.5; 3]);
    }
}
