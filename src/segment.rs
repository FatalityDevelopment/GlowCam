//! Tells the person from the background with Google's MediaPipe selfie model, built into the app.

use crate::camera::Frame;
use std::sync::Arc;
use tract_onnx::prelude::*;

const MODEL: &[u8] = include_bytes!("../models/selfie_segmentation_landscape.onnx");
pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 144;

pub struct Segmenter {
    model: Arc<TypedRunnableModel>,
    last: Vec<f32>,
}

impl Segmenter {
    pub fn new() -> TractResult<Self> {
        let model = tract_onnx::onnx()
            .with_ignore_output_shapes(true)
            .with_ignore_value_info(true)
            .model_for_read(&mut &*MODEL)?
            .with_input_fact(0, f32::fact([1, 3, HEIGHT, WIDTH]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model, last: Vec::new() })
    }

    /// Forgets the last outline, so an old one is not eased into a new scene.
    pub fn reset(&mut self) {
        self.last.clear();
    }

    /// The outline of the person, stretched over the whole frame: 255 is person.
    pub fn person(&mut self, frame: &Frame) -> TractResult<Vec<u8>> {
        let scale = (frame.width as f32 / WIDTH as f32, frame.height as f32 / HEIGHT as f32);
        let mut input = frame.shrink(WIDTH, HEIGHT, (0.0, 0.0), scale);
        input.iter_mut().for_each(|v| *v /= 255.0);
        // The model wants red first; the frame has blue first.
        let (blue, rest) = input.split_at_mut(WIDTH * HEIGHT);
        blue.swap_with_slice(&mut rest[WIDTH * HEIGHT..]);

        let input = Tensor::from_shape(&[1, 3, HEIGHT, WIDTH], &input)?;
        let out = self.model.run(tvec!(input.into()))?;
        let now = out[0].to_plain_array_view::<f32>()?;
        if self.last.len() == now.len() {
            // Small changes are flicker and are eased; big ones are movement and go straight in.
            for (old, new) in self.last.iter_mut().zip(now) {
                let change = new - *old;
                *old += change * (0.35 + change.abs()).min(1.0);
            }
        } else {
            self.last = now.iter().copied().collect();
        }
        Ok(self.last.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn outlines_the_drawn_person() {
        let mask = Segmenter::new().unwrap().person(&demo::frame(1)).unwrap();
        let (_, _, truth) = demo::person();
        assert_eq!(mask.len(), truth.len());
        let (mut both, mut either) = (0, 0);
        for (a, b) in mask.iter().zip(&truth) {
            both += u32::from(*a > 127 && *b > 127);
            either += u32::from(*a > 127 || *b > 127);
        }
        let overlap = both as f32 / either as f32;
        assert!(overlap > 0.85, "only {overlap} overlap");
    }

    #[test]
    fn a_blank_wall_has_no_person() {
        let data = vec![128; 1280 * 720 * 4];
        let frame = Frame { width: 1280, height: 720, data, seq: 1 };
        let mask = Segmenter::new().unwrap().person(&frame).unwrap();
        let share = mask.iter().filter(|v| **v > 127).count() as f32 / mask.len() as f32;
        assert!(share < 0.02, "{share} of a wall was taken for a person");
    }
}
