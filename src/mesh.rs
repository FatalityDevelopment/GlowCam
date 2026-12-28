//! The face map: 478 points on the lips, eyes, irises and outline of the face, from Google's
//! MediaPipe Face Mesh model, which is built into the app. It says where things are on a face. It cannot tell whose face it is.

use crate::camera::Frame;
use crate::face::Found;
use crate::ml::Model;
use windows::core::Result;

const MODEL: &[u8] = include_bytes!("../models/face_landmarks.onnx");
const SIZE: usize = 256;
pub const POINTS: usize = 478;

/// Where every point is, in pixels of the frame or 0..1 of it.
pub type Map = [[f32; 2]; POINTS];

pub const LIPS_OUTER: [usize; 20] =
    [61, 146, 91, 181, 84, 17, 314, 405, 321, 375, 291, 409, 270, 269, 267, 0, 37, 39, 40, 185];
/// Matches `LIPS_OUTER` point for point, so the two make a ring.
pub const LIPS_INNER: [usize; 20] =
    [78, 95, 88, 178, 87, 14, 317, 402, 318, 324, 308, 415, 310, 311, 312, 13, 82, 81, 80, 191];
/// The two eyes, as seen in the picture: left, then right.
pub const EYES: [[usize; 16]; 2] = [
    [33, 7, 163, 144, 145, 153, 154, 155, 133, 173, 157, 158, 159, 160, 161, 246],
    [362, 382, 381, 380, 374, 373, 390, 249, 263, 466, 388, 387, 386, 385, 384, 398],
];
/// The middle of each iris, followed by four points on its edge.
pub const IRISES: [[usize; 5]; 2] = [[468, 469, 470, 471, 472], [473, 474, 475, 476, 477]];
pub const CHEEKS: [usize; 2] = [50, 280];
/// The widest points of the face, and its top and chin.
pub const SIDES: [usize; 2] = [234, 454];
pub const TOP: usize = 10;
pub const CHIN: usize = 152;

/// A square on the frame, turned with the head.
#[derive(Clone, Copy, Debug)]
struct Square {
    middle: [f32; 2],
    side: f32,
    turn: f32,
}

impl Square {
    fn around(points: impl Iterator<Item = [f32; 2]> + Clone, left_eye: [f32; 2], right_eye: [f32; 2]) -> Self {
        let turn = (right_eye[1] - left_eye[1]).atan2(right_eye[0] - left_eye[0]);
        let (sin, cos) = turn.sin_cos();
        // Measured along the head, not the picture, so a tilted face is not cut off.
        let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
        for [x, y] in points {
            for (k, v) in [x * cos + y * sin, y * cos - x * sin].into_iter().enumerate() {
                (low[k], high[k]) = (low[k].min(v), high[k].max(v));
            }
        }
        let [a, d] = [0, 1].map(|k| (low[k] + high[k]) / 2.0);
        let side = (high[0] - low[0]).max(high[1] - low[1]) * 1.5;
        Self { middle: [a * cos - d * sin, a * sin + d * cos], side: side.max(16.0), turn }
    }

    /// From the model's own 0..256 to the frame.
    fn out(&self, x: f32, y: f32) -> [f32; 2] {
        let (sin, cos) = self.turn.sin_cos();
        let scale = self.side / SIZE as f32;
        let (x, y) = ((x - SIZE as f32 / 2.0) * scale, (y - SIZE as f32 / 2.0) * scale);
        [self.middle[0] + x * cos - y * sin, self.middle[1] + x * sin + y * cos]
    }

    /// The square as the model wants it: red, green and blue together, 0..1.
    fn cut(&self, frame: &Frame) -> Vec<f32> {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let mut out = vec![0.0; SIZE * SIZE * 3];
        // Where pixels would be skipped, four are averaged. Otherwise it blends between neighbours.
        let many = if self.side > SIZE as f32 * 1.6 { 2 } else { 1 };
        let share = 1.0 / (many * many) as f32 / 255.0;
        let start = self.out(0.0, 0.0);
        let along = [self.turn.cos(), self.turn.sin()].map(|v| v * self.side / SIZE as f32);
        let offsets: Vec<(f32, f32)> = (0..many * many)
            .map(|k| {
                let inside = |n: usize| (n as f32 + 0.5) / many as f32;
                let [x, y] = self.out(inside(k % many), inside(k / many));
                (x - start[0], y - start[1])
            })
            .collect();
        for (i, px) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let (x, y) = ((i % SIZE) as f32, (i / SIZE) as f32);
            for (ox, oy) in &offsets {
                // The same as `out`, with the slow parts done once for the whole picture.
                let (fx, fy) =
                    (start[0] + x * along[0] - y * along[1] + ox, start[1] + x * along[1] + y * along[0] + oy);
                let (fx, fy) = (fx - 0.5, fy - 0.5);
                if fx < 0.0 || fy < 0.0 || fx >= (w - 1) as f32 || fy >= (h - 1) as f32 {
                    continue;
                }
                if many > 1 {
                    let at = ((fy + 0.5) as usize * w + (fx + 0.5) as usize) * 4;
                    for (v, value) in px.iter_mut().zip([frame.data[at + 2], frame.data[at + 1], frame.data[at]]) {
                        *v += f32::from(value) * share;
                    }
                    continue;
                }
                let (ix, iy) = (fx as usize, fy as usize);
                let (tx, ty) = (fx - ix as f32, fy - iy as f32);
                let at = (iy * w + ix) * 4;
                let (upper, lower) = (&frame.data[at..at + 8], &frame.data[at + w * 4..at + w * 4 + 8]);
                for (channel, v) in px.iter_mut().enumerate() {
                    let [a, b, c, d] =
                        [upper[2 - channel], upper[6 - channel], lower[2 - channel], lower[6 - channel]].map(f32::from);
                    let top = a * (1.0 - tx) + b * tx;
                    let bottom = c * (1.0 - tx) + d * tx;
                    *v += (top * (1.0 - ty) + bottom * ty) * share;
                }
            }
        }
        out
    }
}

pub struct Mapper {
    model: Model,
    last: Option<Square>,
}

impl Mapper {
    pub fn new() -> Result<Self> {
        let shape = [1, SIZE as i64, SIZE as i64, 3];
        Ok(Self { model: Model::new(MODEL, &shape, &["Identity", "Identity_1"])?, last: None })
    }

    pub fn forget(&mut self) {
        self.last = None;
    }

    /// The face it had hold of last time, without looking for one. None once it is gone.
    pub fn follow(&mut self, frame: &Frame) -> Result<Option<Map>> {
        let Some(square) = self.last else { return Ok(None) };
        self.map(frame, square)
    }

    /// A face the detector has just found.
    pub fn start(&mut self, frame: &Frame, found: &Found) -> Result<Option<Map>> {
        let f = found.face;
        let corners = [[f.x, f.y], [f.x + f.w, f.y], [f.x, f.y + f.h], [f.x + f.w, f.y + f.h]];
        let rough = Square::around(corners.into_iter(), found.points[0], found.points[1]);
        // The first go only finds the square. The second one is exact.
        match self.map(frame, rough)? {
            Some(_) => self.follow(frame),
            None => Ok(None),
        }
    }

    #[cfg(test)]
    pub fn cut_again(&self, frame: &Frame) -> Vec<f32> {
        self.last.unwrap().cut(frame)
    }

    fn map(&mut self, frame: &Frame, square: Square) -> Result<Option<Map>> {
        let mut input = square.cut(frame);
        crate::lift::face(&mut input, SIZE);
        let out = self.model.run(&input)?;
        let sure = 1.0 / (1.0 + (-out[1][0]).exp());
        if sure < 0.5 || out[0].len() < POINTS * 3 {
            self.last = None;
            return Ok(None);
        }
        let map: Map = std::array::from_fn(|i| square.out(out[0][i * 3], out[0][i * 3 + 1]));
        self.last = Some(Square::around(map[..468].iter().copied(), map[33], map[263]));
        Ok(Some(map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;
    use crate::face::FaceBox;

    #[test]
    fn the_square_turns_with_the_head() {
        // A face of 100 by 100 around 200,200, tilted by 30 degrees.
        let (sin, cos) = 30_f32.to_radians().sin_cos();
        let turned = |x: f32, y: f32| [200.0 + x * cos - y * sin, 200.0 + x * sin + y * cos];
        let corners = [turned(-50.0, -50.0), turned(50.0, -50.0), turned(-50.0, 50.0), turned(50.0, 50.0)];
        let square = Square::around(corners.into_iter(), turned(-20.0, -10.0), turned(20.0, -10.0));
        assert!((square.side - 150.0).abs() < 0.1 && (square.turn.to_degrees() - 30.0).abs() < 0.1, "{square:?}");
        let [x, y] = square.out(128.0, 128.0);
        assert!((x - 200.0).abs() < 0.1 && (y - 200.0).abs() < 0.1);
    }

    #[test]
    fn cuts_out_exactly_its_square() {
        // Every pixel holds its own place, so the cut shows where each value came from.
        let data = (0..720 * 1280_u32).flat_map(|i| [0, (i / 1280 / 4) as u8, (i % 1280 / 8) as u8, 255]).collect();
        let frame = Frame { width: 1280, height: 720, data, seq: 1, time: 0 };
        for (side, turn) in [(250.0, 0.3), (560.0, -0.2), (500.0, 0.0)] {
            let square = Square { middle: [640.0, 360.0], side, turn };
            let cut = square.cut(&frame);
            for (i, px) in cut.as_chunks::<3>().0.iter().enumerate().step_by(97) {
                let [x, y] = square.out((i % SIZE) as f32 + 0.5, (i / SIZE) as f32 + 0.5);
                let (sx, sy) = (px[0] * 255.0 * 8.0 + 4.0, px[1] * 255.0 * 4.0 + 2.0);
                assert!((sx - x).abs() < 6.0 && (sy - y).abs() < 4.0, "{x},{y} came from {sx},{sy}");
            }
        }
    }

    #[test]
    fn maps_the_drawn_face() {
        let frame = demo::frame(1);
        let found = Found { face: FaceBox { x: 490.0, y: 205.0, w: 300.0, h: 350.0 }, points: demo::POINTS };
        let map = Mapper::new().unwrap().start(&frame, &found).unwrap().expect("a face");
        for (point, [x, y]) in [(468, [575.0, 300.0]), (473, [705.0, 300.0]), (13, [640.0, 452.0])] {
            let [mx, my] = map[point];
            assert!((mx - x).hypot(my - y) < 25.0, "point {point} is at {mx},{my} but belongs at {x},{y}");
        }
    }

    #[test]
    fn holds_on_to_a_face_in_the_dark() {
        let mut mapper = Mapper::new().unwrap();
        let found = Found { face: FaceBox { x: 490.0, y: 205.0, w: 300.0, h: 350.0 }, points: demo::POINTS };
        mapper.start(&demo::frame(1), &found).unwrap().expect("a face");
        let mut seed = 7_u32;
        for _ in 0..5 {
            let mut frame = demo::frame(1);
            for v in &mut frame.data {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *v = (f32::from(*v) * 0.1 + (seed >> 24) as f32 / 8.0 - 16.0).clamp(0.0, 255.0) as u8;
            }
            let map = mapper.follow(&frame).unwrap().expect("still a face");
            let [x, y] = map[468];
            assert!((x - 575.0).hypot(y - 300.0) < 30.0, "the eye is at {x},{y}");
        }
    }

    #[test]
    fn a_wall_is_not_a_face() {
        let frame = Frame { width: 1280, height: 720, data: vec![128; 1280 * 720 * 4], seq: 1, time: 0 };
        let found = Found { face: FaceBox { x: 400.0, y: 200.0, w: 200.0, h: 260.0 }, points: demo::POINTS };
        let mut mapper = Mapper::new().unwrap();
        assert!(mapper.start(&frame, &found).unwrap().is_none());
        assert!(mapper.follow(&frame).unwrap().is_none());
    }
}
