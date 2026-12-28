//! Finds the face with YuNet, a small open model from OpenCV that is built into the app.

use crate::camera::Frame;
use crate::face::{FaceBox, Found};
use crate::ml::Model;
use windows::core::Result;

const MODEL: &[u8] = include_bytes!("../models/face_detection_yunet_2023mar.onnx");
const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const STRIDES: [usize; 3] = [8, 16, 32];
const MIN_SCORE: f32 = 0.6;

pub struct Detector {
    model: Model,
    last: Option<FaceBox>,
    checks: u32,
}

impl Detector {
    pub fn new() -> Result<Self> {
        // The file is labelled for 640x640. It works at any multiple of 32, and smaller is faster.
        // Both sizes take the same number of bytes, so the label can be changed in place.
        const LABEL: [u8; 10] = [10, 3, 8, 0x80, 5, 10, 3, 8, 0x80, 5];
        const OURS: [u8; 10] = [10, 3, 8, 0xC0, 1, 10, 3, 8, 0xC0, 2];
        let mut onnx = MODEL.to_vec();
        let at = onnx.windows(10).position(|w| w == LABEL).expect("the model file has changed");
        onnx[at..at + 10].copy_from_slice(&OURS);
        let shape = [1, 3, HEIGHT as i64, WIDTH as i64];
        let model = Model::new(
            &onnx,
            &shape,
            &[
                "cls_8", "cls_16", "cls_32", "obj_8", "obj_16", "obj_32", //
                "bbox_8", "bbox_16", "bbox_32", "kps_8", "kps_16", "kps_32",
            ],
        )?;
        Ok(Self { model, last: None, checks: 0 })
    }

    /// The largest face, in pixels of the frame. Once found, only the area around it is searched:
    /// it fills more of the model's view, so the eyes and mouth are placed more exactly.
    pub fn track(&mut self, frame: &Frame) -> Result<Option<Found>> {
        self.checks += 1;
        // Now and then the whole picture is searched again, in case someone nearer has arrived.
        let near = self.last.filter(|_| self.checks % 60 != 0);
        let mut found = match near {
            Some(face) => self.close_up(frame, face)?,
            None => None,
        };
        if found.is_none() {
            found = match self.largest(frame)? {
                Some(rough) => self.close_up(frame, rough.face)?.or(Some(rough)),
                None => None,
            };
        }
        self.last = found.map(|f| f.face);
        Ok(found)
    }

    fn close_up(&self, frame: &Frame, face: FaceBox) -> Result<Option<Found>> {
        let scale = (face.h * 1.7 / HEIGHT as f32).max(0.5);
        let from = (
            face.x + face.w / 2.0 - scale * WIDTH as f32 / 2.0,
            face.y + face.h / 2.0 - scale * HEIGHT as f32 / 2.0,
        );
        self.search(frame, from, scale)
    }

    fn largest(&self, frame: &Frame) -> Result<Option<Found>> {
        let (fw, fh) = (frame.width as f32, frame.height as f32);
        // One scale for both directions keeps the face's shape; spare room stays black.
        let scale = (fw / WIDTH as f32).max(fh / HEIGHT as f32);
        self.search(frame, (0.0, 0.0), scale)
    }

    fn search(&self, frame: &Frame, from: (f32, f32), scale: f32) -> Result<Option<Found>> {
        let input = frame.shrink(WIDTH, HEIGHT, from, (scale, scale));
        let out = self.model.run(&input)?;

        // Outputs come in threes, one per stride: class, objectness, box, then landmarks.
        let mut best: Option<Found> = None;
        for (i, stride) in STRIDES.into_iter().enumerate() {
            let read = |n: usize| &out[n * 3 + i];
            let (class, object, boxes, marks) = (read(0), read(1), read(2), read(3));
            let columns = WIDTH / stride;
            for cell in 0..columns * (HEIGHT / stride) {
                let (c, o) = (class[cell].clamp(0.0, 1.0), object[cell].clamp(0.0, 1.0));
                if (c * o).sqrt() < MIN_SCORE {
                    continue;
                }
                let s = stride as f32;
                let cx = ((cell % columns) as f32 + boxes[cell * 4]) * s;
                let cy = ((cell / columns) as f32 + boxes[cell * 4 + 1]) * s;
                let (w, h) = (boxes[cell * 4 + 2].exp() * s, boxes[cell * 4 + 3].exp() * s);
                if best.is_none_or(|b| w * h > b.face.w * b.face.h) {
                    let points = std::array::from_fn(|p| {
                        [
                            ((cell % columns) as f32 + marks[cell * 10 + p * 2]) * s,
                            ((cell / columns) as f32 + marks[cell * 10 + p * 2 + 1]) * s,
                        ]
                    });
                    best = Some(Found { face: FaceBox { x: cx - w / 2.0, y: cy - h / 2.0, w, h }, points });
                }
            }
        }
        Ok(best.map(|b| b.scaled(scale, scale).moved(from.0, from.1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn finds_the_drawn_face_where_it_is() {
        let Found { face: found, points } =
            Detector::new().unwrap().track(&demo::frame(1)).unwrap().expect("a face");
        for (point, drawn) in points.iter().zip(demo::POINTS) {
            let off = (point[0] - drawn[0]).hypot(point[1] - drawn[1]);
            // A drawing is not a real face, so this only checks each point is the right feature.
            assert!(off < 40.0, "{point:?} should be near {drawn:?}");
        }
        let (cx, cy) = (found.x + found.w / 2.0, found.y + found.h / 2.0);
        assert!((cx - 640.0).abs() < 40.0 && (cy - 370.0).abs() < 60.0, "{found:?}");
        assert!(found.w > 180.0 && found.w < 420.0, "{found:?}");
    }

    #[test]
    fn keeps_hold_of_a_face_and_lets_go_when_it_leaves() {
        let mut detector = Detector::new().unwrap();
        let first = detector.track(&demo::frame(1)).unwrap().expect("a face").face;
        let next = detector.track(&demo::frame(2)).unwrap().expect("still a face").face;
        assert!((first.x - next.x).abs() < 15.0 && (first.w - next.w).abs() < 25.0, "{first:?} {next:?}");
        let empty = Frame { width: 1280, height: 720, data: vec![128; 1280 * 720 * 4], seq: 3, time: 0 };
        assert_eq!(detector.track(&empty).unwrap(), None);
    }

    #[test]
    fn finds_nothing_on_a_blank_wall() {
        for (width, height) in [(1280, 720), (640, 480)] {
            let data = vec![128; (width * height * 4) as usize];
            let frame = Frame { width, height, data, seq: 1, time: 0 };
            assert_eq!(Detector::new().unwrap().track(&frame).unwrap(), None);
        }
    }
}
