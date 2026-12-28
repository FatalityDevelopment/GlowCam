//! Tells the person from the background with Google's MediaPipe selfie model, built into the app.

use crate::camera::Frame;
use crate::ml::Model;
use windows::core::Result;

const MODEL: &[u8] = include_bytes!("../models/selfie_segmentation_landscape.onnx");
pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 144;

pub struct Segmenter {
    model: Model,
    last: Vec<f32>,
}

impl Segmenter {
    pub fn new() -> Result<Self> {
        // The file says it is format 10. Windows knows up to 9, and nothing in it needs newer than 8.
        let mut onnx = MODEL.to_vec();
        assert_eq!(onnx[..2], [8, 10], "the model file has changed");
        onnx[1] = 8;
        let model = Model::new(&onnx, &[1, 3, HEIGHT as i64, WIDTH as i64], &["alphas"])?;
        Ok(Self { model, last: Vec::new() })
    }

    /// Forgets the last outline, so an old one is not eased into a new scene.
    pub fn reset(&mut self) {
        self.last.clear();
    }

    /// The outline of the person, stretched over the whole frame: 255 is person.
    pub fn person(&mut self, frame: &Frame) -> Result<Vec<u8>> {
        let scale = (frame.width as f32 / WIDTH as f32, frame.height as f32 / HEIGHT as f32);
        let mut input = frame.shrink(WIDTH, HEIGHT, (0.0, 0.0), scale);
        input.iter_mut().for_each(|v| *v /= 255.0);
        // The model wants red first; the frame has blue first.
        let (blue, rest) = input.split_at_mut(WIDTH * HEIGHT);
        blue.swap_with_slice(&mut rest[WIDTH * HEIGHT..]);

        let now = self.model.run(&input)?.remove(0);
        if self.last.len() == now.len() {
            // Small changes are flicker and are eased; big ones are movement and go straight in.
            for (old, new) in self.last.iter_mut().zip(&now) {
                let change = new - *old;
                if change.abs() < 0.004 {
                    // Easing forever ends in numbers so tiny that processors get slow at them.
                    *old = *new;
                } else {
                    *old += change * (0.35 + change.abs()).min(1.0);
                }
            }
        } else {
            self.last = now;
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
        let frame = Frame { width: 1280, height: 720, data, seq: 1, time: 0 };
        let mask = Segmenter::new().unwrap().person(&frame).unwrap();
        let share = mask.iter().filter(|v| **v > 127).count() as f32 / mask.len() as f32;
        assert!(share < 0.02, "{share} of a wall was taken for a person");
    }

    #[test]
    #[ignore = "for looking at, not for checking"]
    fn time_models() {
        let frame = demo::frame(1);
        let mut segmenter = Segmenter::new().unwrap();
        let mut detector = crate::detect::Detector::new().unwrap();
        let input = vec![0.4; 3 * WIDTH * HEIGHT];
        let mut time = |name: &str, job: &mut dyn FnMut()| {
            let mut times: Vec<f64> = (0..60)
                .map(|_| {
                    let t = std::time::Instant::now();
                    job();
                    let took = t.elapsed().as_secs_f64() * 1000.0;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    took
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("{name}: {:.1} ms typical, {:.1} ms slowest 5%", times[30], times[56]);
        };
        time("shrink", &mut || drop(frame.shrink(WIDTH, HEIGHT, (0.0, 0.0), (5.0, 5.0))));
        time("outline engine", &mut || drop(segmenter.model.run(&input).unwrap()));
        time("outline in all", &mut || drop(segmenter.person(&frame).unwrap()));
        time("face in all", &mut || assert!(detector.track(&frame).unwrap().is_some()));
        let found = detector.track(&frame).unwrap().unwrap();
        let mut mapper = crate::mesh::Mapper::new().unwrap();
        mapper.start(&frame, &found).unwrap().unwrap();
        time("face map picture", &mut || assert!(!mapper.cut_again(&frame).is_empty()));
        time("face map in all", &mut || assert!(mapper.follow(&frame).unwrap().is_some()));
    }
}
