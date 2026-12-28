//! Brightens pictures from a dark room. At full speed a webcam has less time to gather light than it
//! would like, so it is made up for here, before anything else looks at the picture.

use crate::camera::Frame;

/// Where the usual and the brightest parts of a dark picture are brought to, and the most that any
/// part is multiplied by: past that there is only grain.
const USUAL: f32 = 60.0;
const BRIGHTEST: f32 = 190.0;
const MOST: f32 = 6.0;

/// What is asked of the picture: black, usual and bright parts, 0 to 255.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Levels([f32; 3]);

impl Levels {
    fn of(frame: &Frame) -> Self {
        let mut light: Vec<u8> = frame.data.as_chunks::<4>().0.iter().step_by(89).map(|px| px[1]).collect();
        light.sort_unstable();
        Self([2, 50, 98].map(|percent| light.get(light.len() * percent / 100).map_or(0.0, |v| f32::from(*v))))
    }

    /// How far from bright enough, 0 to 1.
    fn need(self) -> f32 {
        let [_, usual, bright] = self.0;
        let need = ((BRIGHTEST - bright) / 60.0).max((USUAL - usual) / 30.0).clamp(0.0, 1.0);
        // Dull is not dark: with plenty of light in the usual parts there is nothing to make up for.
        need * ((100.0 - usual) / 40.0).clamp(0.0, 1.0)
    }

    fn curve(self) -> [u8; 256] {
        let need = self.need();
        let [black, usual, bright] = self.0;
        let black = black.min(20.0) * need;
        let (usual, bright) = ((usual - black).max(1.0), (bright - black).max(4.0));
        let top = (bright * MOST).min(BRIGHTEST.max(bright + black));
        // Bends so that both the usual and the bright parts end up where they belong.
        let share = (USUAL.max(usual) / top).clamp(0.01, 0.99).ln() / (usual / bright).clamp(0.01, 0.99).ln();
        let bend = share.clamp(0.6, 1.0);
        std::array::from_fn(|v| {
            let x = (v as f32 - black).max(0.0);
            let lifted = if x < bright {
                (top * (x / bright).powf(bend)).min(x * MOST)
            } else {
                // The few brighter parts, such as a lamp, share what is left without burning out.
                top + (255.0 - top) * (x - bright) / (255.0 - black - bright).max(1.0)
            };
            (v as f32 + (lifted - v as f32) * need).round().clamp(0.0, 255.0) as u8
        })
    }
}

#[derive(Default)]
pub struct Lift {
    levels: Option<Levels>,
    count: u32,
    /// How much was done to the last picture, 0 to 1. Its grain grew as well.
    pub amount: f32,
}

impl Lift {
    pub fn apply(&mut self, frame: &mut Frame) {
        // The light changes slowly, and following it slowly keeps the picture from flickering.
        if self.count.is_multiple_of(5) {
            let now = Levels::of(frame);
            let was = self.levels.unwrap_or(now);
            self.levels = Some(Levels(std::array::from_fn(|i| was.0[i] + (now.0[i] - was.0[i]) * 0.25)));
        }
        self.count = self.count.wrapping_add(1);
        let Some(levels) = self.levels else { return };
        self.amount = levels.need();
        let curve = levels.curve();
        if curve.iter().enumerate().all(|(i, v)| i == usize::from(*v)) {
            return;
        }
        for px in frame.data.as_chunks_mut::<4>().0 {
            for v in &mut px[..3] {
                *v = curve[usize::from(*v)];
            }
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// For the model that maps a face: a dark cut-out of 0 to 1 is brightened and its grain is smoothed.
/// Without that it loses hold of the face, and finding it again takes far longer.
pub fn face(px: &mut Vec<f32>, size: usize) {
    let mut light: Vec<f32> = px.iter().skip(1).step_by(3 * 13).copied().collect();
    light.sort_unstable_by(f32::total_cmp);
    let (usual, bright) = (light[light.len() / 2], light[light.len() * 95 / 100]);
    if usual > 0.3 || bright <= 0.0 {
        return;
    }
    let gain = (0.8 / bright).clamp(1.0, 8.0);
    let bend = (0.42_f32.ln() / (usual * gain).clamp(0.02, 0.98).ln()).clamp(0.45, 1.0);
    let curve: [f32; 257] = std::array::from_fn(|v| (v as f32 / 256.0 * gain).min(1.0).powf(bend));
    // Three by three, across and then down.
    let mut across = vec![0.0; px.len()];
    let row = size * 3;
    for i in 3..px.len() - 3 {
        across[i] = (px[i - 3] + px[i] + px[i + 3]) / 3.0;
    }
    for i in row..px.len() - row {
        px[i] = (across[i - row] + across[i] + across[i + row]) / 3.0;
    }
    for v in px {
        let at = v.clamp(0.0, 0.999) * 256.0;
        let low = at as usize;
        *v = curve[low] + (curve[low + 1] - curve[low]) * (at - low as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn a_well_lit_picture_is_left_alone() {
        let curve = Levels([8.0, 110.0, 230.0]).curve();
        assert!(curve.iter().enumerate().all(|(i, v)| i == usize::from(*v)));
    }

    #[test]
    fn a_dark_picture_is_brought_up() {
        // As measured on a webcam at full speed in a dark room.
        let curve = Levels([4.0, 7.0, 54.0]).curve();
        assert!((15..=40).contains(&curve[7]) && (170..=200).contains(&curve[54]), "{} {}", curve[7], curve[54]);
        assert!(curve.is_sorted() && curve[0] == 0 && curve[255] == 255, "{curve:?}");
        for black in [0.0, 5.0, 45.0] {
            for (usual, bright) in [(0.0, 0.0), (1.0, 3.0), (47.0, 48.0), (20.0, 250.0), (59.0, 189.0)] {
                let levels = Levels([black, f32::max(usual, black), f32::max(bright, black)]);
                assert!(levels.curve().is_sorted(), "{levels:?}");
            }
        }
    }

    #[test]
    fn follows_the_light_without_flicker() {
        let mut lift = Lift::default();
        let usual = |light: f32, lift: &mut Lift| {
            let mut frame = demo::frame(1);
            frame.data.iter_mut().for_each(|v| *v = (f32::from(*v) * light) as u8);
            lift.apply(&mut frame);
            Levels::of(&frame).0[1]
        };
        let dark: Vec<f32> = (0..40).map(|_| usual(0.12, &mut lift)).collect();
        assert!(dark.iter().all(|v| (v - dark[0]).abs() < 2.0) && dark[0] > 45.0, "{dark:?}");
        let lit = (0..200).map(|_| usual(1.0, &mut lift)).last().unwrap();
        assert!((lit - Levels::of(&demo::frame(1)).0[1]).abs() < 2.0);
    }
}
