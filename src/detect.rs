//! Finds the face with YuNet, a small open model from OpenCV that is built into the app.

use crate::camera::Frame;
use crate::face::{FaceBox, Found};
use std::sync::Arc;
use tract_onnx::prelude::*;

const MODEL: &[u8] = include_bytes!("../models/face_detection_yunet_2023mar.onnx");
const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const STRIDES: [usize; 3] = [8, 16, 32];
const MIN_SCORE: f32 = 0.6;

pub struct Detector {
    model: Arc<TypedRunnableModel>,
}

impl Detector {
    pub fn new() -> TractResult<Self> {
        let shape = [1, 3, HEIGHT, WIDTH];
        // The file is labelled for 640x640. It works at any multiple of 32, and smaller is faster.
        let model = tract_onnx::onnx()
            .with_ignore_output_shapes(true)
            .with_ignore_value_info(true)
            .model_for_read(&mut &*MODEL)?
            .with_input_fact(0, f32::fact(shape).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model })
    }

    /// The largest face, in pixels of the frame.
    pub fn largest(&self, frame: &Frame) -> TractResult<Option<Found>> {
        let (input, scale) = shrink(frame);
        let input = Tensor::from_shape(&[1, 3, HEIGHT, WIDTH], &input)?;
        let out = self.model.run(tvec!(input.into()))?;

        // Outputs come in threes, one per stride: class, objectness, box, then landmarks.
        let mut best: Option<Found> = None;
        for (i, stride) in STRIDES.into_iter().enumerate() {
            let read = |n: usize| out[n * 3 + i].to_plain_array_view::<f32>();
            let (class, object, boxes, marks) = (read(0)?, read(1)?, read(2)?, read(3)?);
            let columns = WIDTH / stride;
            for cell in 0..columns * (HEIGHT / stride) {
                let (c, o) = (class[[0, cell, 0]].clamp(0.0, 1.0), object[[0, cell, 0]].clamp(0.0, 1.0));
                if (c * o).sqrt() < MIN_SCORE {
                    continue;
                }
                let s = stride as f32;
                let cx = ((cell % columns) as f32 + boxes[[0, cell, 0]]) * s;
                let cy = ((cell / columns) as f32 + boxes[[0, cell, 1]]) * s;
                let (w, h) = (boxes[[0, cell, 2]].exp() * s, boxes[[0, cell, 3]].exp() * s);
                if best.is_none_or(|b| w * h > b.face.w * b.face.h) {
                    let points = std::array::from_fn(|p| {
                        [
                            ((cell % columns) as f32 + marks[[0, cell, p * 2]]) * s,
                            ((cell / columns) as f32 + marks[[0, cell, p * 2 + 1]]) * s,
                        ]
                    });
                    best = Some(Found { face: FaceBox { x: cx - w / 2.0, y: cy - h / 2.0, w, h }, points });
                }
            }
        }
        Ok(best.map(|b| b.scaled(scale, scale)))
    }
}

/// Shrinks the frame to the model's size, averaging so nothing is skipped. Any spare room on the
/// right or bottom stays black. Returns separate B, G and R pictures and the scale back up.
fn shrink(frame: &Frame) -> (Vec<f32>, f32) {
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    let scale = (fw as f32 / WIDTH as f32).max(fh as f32 / HEIGHT as f32);
    let mut out = vec![0.0; 3 * WIDTH * HEIGHT];
    let span = |i: usize, limit: usize| {
        let start = (i as f32 * scale) as usize;
        (start, (((i + 1) as f32 * scale) as usize).max(start + 1).min(limit))
    };
    for y in 0..HEIGHT {
        let (y0, y1) = span(y, fh);
        for x in 0..WIDTH {
            let (x0, x1) = span(x, fw);
            if y0 >= y1 || x0 >= x1 {
                continue;
            }
            let mut sum = [0_u32; 3];
            for row in y0..y1 {
                for px in frame.data[(row * fw + x0) * 4..(row * fw + x1) * 4].chunks_exact(4) {
                    for (total, v) in sum.iter_mut().zip(px) {
                        *total += u32::from(*v);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as f32;
            for (channel, total) in sum.into_iter().enumerate() {
                out[channel * WIDTH * HEIGHT + y * WIDTH + x] = total as f32 / count;
            }
        }
    }
    (out, scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn finds_the_drawn_face_where_it_is() {
        let Found { face: found, points } =
            Detector::new().unwrap().largest(&demo::frame(1)).unwrap().expect("a face");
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
    fn finds_nothing_on_a_blank_wall() {
        for (width, height) in [(1280, 720), (640, 480)] {
            let data = vec![128; (width * height * 4) as usize];
            let frame = Frame { width, height, data, seq: 1 };
            assert_eq!(Detector::new().unwrap().largest(&frame).unwrap(), None);
        }
    }
}
