//! Tells the person from the background with Google's MediaPipe selfie model, built into the app.

use crate::camera::{Frame, Mask};
use crate::face::Sighting;
use crate::ml::Model;
use std::borrow::Cow;
use windows::core::Result;

const MODEL: &[u8] = include_bytes!("../models/selfie_segmentation_landscape.onnx");
pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 144;

pub struct Segmenter {
    model: Model,
    last: Vec<f32>,
    /// How much brighter the model gets the picture.
    gain: f32,
    /// And how much its shadows are opened up: 1 is not at all.
    bend: f32,
}

impl Segmenter {
    pub fn new() -> Result<Self> {
        // The file says it is format 10. Windows knows up to 9, and nothing in it needs newer than 8.
        let mut onnx = MODEL.to_vec();
        assert_eq!(onnx[..2], [8, 10], "the model file has changed");
        onnx[1] = 8;
        let model = Model::new(&onnx, &[1, 3, HEIGHT as i64, WIDTH as i64], &["alphas"])?;
        Ok(Self { model, last: Vec::new(), gain: 1.0, bend: 1.0 })
    }

    /// Forgets the last outline, so an old one is not eased into a new scene.
    pub fn reset(&mut self) {
        self.last.clear();
    }

    /// The outline of the person, stretched over the whole frame: 255 is person.
    pub fn person(&mut self, frame: &Frame) -> Result<Vec<u8>> {
        let scale = (frame.width as f32 / WIDTH as f32, frame.height as f32 / HEIGHT as f32);
        let mut input = frame.shrink(WIDTH, HEIGHT, (0.0, 0.0), scale);
        // In a dark picture the model finds nobody, or takes the whole room for a person.
        let mut sorted = input.clone();
        let bright = *sorted.select_nth_unstable_by(input.len() * 98 / 100, f32::total_cmp).1;
        let gain = (204.0 / bright.max(1.0)).clamp(1.0, 10.0);
        // With only the shadows dark, it finds the face and loses the body below it.
        let usual = *sorted.select_nth_unstable_by(input.len() / 2, f32::total_cmp).1;
        let bend = 0.42_f32.ln() / (usual * gain / 255.0).clamp(0.02, 0.98).ln();
        // Changed gently, except at the start, so the outline does not flicker with the light.
        let ease = if self.last.is_empty() { 1.0 } else { 0.2 };
        self.gain += (gain - self.gain) * ease;
        self.bend += (bend.clamp(0.33, 1.0) - self.bend) * ease;
        // Looking it up is far quicker than working it out for every pixel.
        let curve: [f32; 256] = std::array::from_fn(|v| (v as f32 * self.gain / 255.0).min(1.0).powf(self.bend));
        input.iter_mut().for_each(|v| {
            let low = (*v as usize).min(254);
            *v = curve[low] + (curve[low + 1] - curve[low]) * (*v - low as f32);
        });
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

/// The outline, with a plain head and shoulders added if it has lost someone whose face is in plain
/// sight. A rough edge is better than vanishing from your own picture.
pub fn with_head<'a>(mask: &'a Mask, seen: Option<&Sighting>) -> Cow<'a, Mask> {
    let (w, h, bytes) = mask;
    let Some(seen) = seen else { return Cow::Borrowed(mask) };
    let at = |[x, y]: [f32; 2]| {
        let place = |v: f32, size: u32| ((v * size as f32) as i64).clamp(0, i64::from(size) - 1) as usize;
        u32::from(bytes[place(y, *h) * *w as usize + place(x, *w)])
    };
    let f = seen.face;
    let middle = [f.x + f.w / 2.0, f.y + f.h * 0.42];
    // A little more than the face for the hair, then shoulders from under the chin down.
    let head = (middle, [f.w * 0.68, f.h * 0.72]);
    let shoulders = ([middle[0], f.y + f.h * 2.35], [f.w * 1.5, f.h * 1.3]);
    let chest = [-0.5, 0.0, 0.5].map(|x| [middle[0] + f.w * x, (f.y + f.h * 1.65).min(0.99)]);
    let mut shapes = Vec::new();
    if seen.points.iter().map(|p| at(*p)).sum::<u32>() <= 5 * 110 {
        shapes.push(head);
    }
    if chest.iter().map(|p| at(*p)).sum::<u32>() <= 3 * 90 {
        shapes.push(shoulders);
    }
    if shapes.is_empty() {
        return Cow::Borrowed(mask);
    }
    let mut out = mask.clone();
    for (i, v) in out.2.iter_mut().enumerate() {
        let (x, y) = ((i as u32 % w) as f32 / *w as f32, (i as u32 / w) as f32 / *h as f32);
        for ([cx, cy], [rx, ry]) in &shapes {
            let far = ((x - cx) / rx).hypot((y - cy) / ry);
            *v = (*v).max(((1.0 - far) * 1500.0).clamp(0.0, 255.0) as u8);
        }
    }
    Cow::Owned(out)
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
    fn a_dark_room_does_not_hide_the_person() {
        let (_, _, truth) = demo::person();
        let mut frame = demo::frame(1);
        let mut seed = 7_u32;
        for v in &mut frame.data {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *v = (f32::from(*v) * 0.03 + (seed >> 24) as f32 / 32.0 - 4.0).clamp(0.0, 255.0) as u8;
        }
        let mask = Segmenter::new().unwrap().person(&frame).unwrap();
        let person = truth.iter().filter(|v| **v > 127).count() as f32;
        let found = mask.iter().zip(&truth).filter(|(a, b)| **a > 127 && **b > 127).count() as f32;
        assert!(found / person > 0.9, "only {} of the person is left", found / person);
    }

    #[test]
    fn a_face_is_never_part_of_the_background() {
        let seen = demo::sighting();
        let lost = (WIDTH as u32, HEIGHT as u32, vec![0; WIDTH * HEIGHT]);
        let mask = with_head(&lost, Some(&seen));
        let at = |x: usize, y: usize| mask.2[y / 5 * WIDTH + x / 5];
        assert!(at(640, 385) == 255 && at(575, 300) == 255 && at(640, 700) == 255);
        assert!(at(60, 60) == 0 && at(1200, 300) == 0);
        // Only the body is lost: a head must not float.
        let mut floating = demo::person();
        floating.2.iter_mut().skip(HEIGHT * 7 / 10 * WIDTH).for_each(|v| *v = 0);
        let mask = with_head(&floating, Some(&seen));
        assert!(mask.2[700 / 5 * WIDTH + 640 / 5] == 255 && mask.2[60 / 5 * WIDTH + 60 / 5] == 0);
        assert!(matches!(with_head(&lost, None), Cow::Borrowed(_)), "nobody there means nobody shown");
        assert!(matches!(with_head(&demo::person(), Some(&seen)), Cow::Borrowed(_)), "a good outline is kept");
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
