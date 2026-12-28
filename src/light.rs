//! Automatic light and colour, and keeping the face in the middle of the picture.

use crate::camera::Frame;
use crate::face::FaceBox;

/// What to do to every pixel: multiply red, green and blue, then raise to a power.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub gain: [f32; 3],
    pub gamma: f32,
}

impl Default for Light {
    fn default() -> Self {
        Self { gain: [1.0; 3], gamma: 1.0 }
    }
}

impl Light {
    /// What this picture needs. It goes by the whole room and never by the face, so nobody's skin
    /// is pushed towards some "right" brightness or colour.
    pub fn measure(frame: &Frame) -> Self {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let step = (w / 160).max(1);
        let mut brightness = Vec::with_capacity(16 * 1024);
        let (mut grey, mut count) = ([0.0_f32; 3], 0.0_f32);
        for y in (step / 2..h).step_by(step) {
            for x in (step / 2..w).step_by(step) {
                let i = (y * w + x) * 4;
                let c = [frame.data[i + 2], frame.data[i + 1], frame.data[i]].map(|v| f32::from(v) / 255.0);
                let luma = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
                brightness.push(luma);
                // Walls, ceilings and clothes that are nearly grey show the colour of the light.
                // Skin, wood and anything vivid would mislead, and so would black and burnt white.
                let vivid = c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
                if vivid < luma * 0.3 && luma > 0.12 && luma < 0.92 {
                    let weight = 1.0 - vivid / (luma * 0.3);
                    for (total, v) in grey.iter_mut().zip(c) {
                        *total += v / luma * weight;
                    }
                    count += weight;
                }
            }
        }
        if brightness.is_empty() {
            return Self::default();
        }
        let mut at = |share: f32| {
            let i = ((brightness.len() - 1) as f32 * share) as usize;
            *brightness.select_nth_unstable_by(i, f32::total_cmp).1
        };
        let (middle, bright) = (at(0.5), at(0.98));

        // First the brightest parts nearly reach white, then the middle is lifted if it is still dark.
        let up = (0.92 / bright.max(0.05)).clamp(1.0, 1.7);
        let lifted = (middle * up).clamp(0.02, 0.98);
        let gamma = if lifted < 0.4 { (0.4_f32.ln() / lifted.ln()).clamp(0.6, 1.0) } else { 1.0 };

        // Only as sure as there is grey to judge by, and never a big change.
        let sure = (count / brightness.len() as f32 / 0.08).clamp(0.0, 1.0);
        let gain = grey.map(|v| {
            let fix = if count > 0.0 { (count / v).clamp(0.82, 1.22) } else { 1.0 };
            up * (1.0 + (fix - 1.0) * 0.8 * sure)
        });
        Self { gain, gamma }
    }

    pub fn towards(self, goal: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self {
            gain: std::array::from_fn(|i| mix(self.gain[i], goal.gain[i])),
            gamma: mix(self.gamma, goal.gamma),
        }
    }

    /// The same change done partly: 0 does nothing.
    pub fn share(self, amount: f32) -> Self {
        Self::default().towards(self, amount)
    }

    /// The colour measured on the face, as it is after this change. Cb, Cr and brightness.
    pub fn on_skin(self, [cb, cr, light]: [f32; 3]) -> [f32; 3] {
        let (b, r) = ((cb - 0.5) * 1.772, (cr - 0.5) * 1.402);
        let rgb = [light + r, light - 0.344_136 * (cb - 0.5) - 0.714_136 * (cr - 0.5), light + b];
        let [r, g, b]: [f32; 3] =
            std::array::from_fn(|i| (rgb[i] * self.gain[i]).clamp(0.0, 1.0).powf(self.gamma));
        [
            0.5 - 0.168_736 * r - 0.331_264 * g + 0.5 * b,
            0.5 + 0.5 * r - 0.418_688 * g - 0.081_312 * b,
            0.299 * r + 0.587 * g + 0.114 * b,
        ]
    }
}

/// The part of the picture that is shown: its middle, and its size where 1 is everything.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framing {
    pub middle: [f32; 2],
    pub size: f32,
    aim: ([f32; 2], f32),
    lost: f32,
}

impl Default for Framing {
    fn default() -> Self {
        Self { middle: [0.5; 2], size: 1.0, aim: ([0.5; 2], 1.0), lost: 0.0 }
    }
}

impl Framing {
    /// Moves a little towards where it should be. `close` is how near to go, 0..1.
    pub fn follow(&mut self, face: Option<FaceBox>, on: bool, close: f32, dt: f32) {
        self.lost = if face.is_some() { 0.0 } else { self.lost + dt };
        if !on || self.lost > 2.0 {
            self.aim = ([0.5; 2], 1.0);
        } else if let Some(f) = face {
            // Past about twice the size, a webcam picture turns soft.
            let size = (f.h / (0.3 + 0.25 * close)).clamp(0.5, 1.0);
            let middle = [f.x + f.w / 2.0, f.y + f.h / 2.0 + size * 0.06];
            // Small movements are left alone, or the picture would never be still.
            let (at, was) = self.aim;
            let moved = (middle[0] - at[0]).abs().max((middle[1] - at[1]).abs()) > was * 0.07;
            if moved || (size - was).abs() > was * 0.12 {
                self.aim = (middle, size);
            }
        }
        let t = 1.0 - (-dt / 0.55).exp();
        self.size += (self.aim.1 - self.size) * t;
        for (middle, aim) in self.middle.iter_mut().zip(self.aim.0) {
            *middle += (aim - *middle) * t;
            // Never past the edge of the picture.
            *middle = middle.clamp(self.size / 2.0, 1.0 - self.size / 2.0);
        }
        if self.is_moving() {
            return;
        }
        (self.middle, self.size) = ([0, 1].map(|i| self.held(i)), self.aim.1);
    }

    fn held(&self, i: usize) -> f32 {
        self.aim.0[i].clamp(self.aim.1 / 2.0, 1.0 - self.aim.1 / 2.0)
    }

    pub fn is_moving(&self) -> bool {
        (self.size - self.aim.1).abs() > 0.0005 || (0..2).any(|i| (self.middle[i] - self.held(i)).abs() > 0.0005)
    }

    /// Left, top and size, 0..1 of the picture.
    pub fn view(&self) -> [f32; 3] {
        [self.middle[0] - self.size / 2.0, self.middle[1] - self.size / 2.0, self.size]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(colour: [u8; 3], lamp: u8) -> Frame {
        let [r, g, b] = colour;
        let mut data = [b, g, r, 255].repeat(320 * 180);
        data[..320 * 9 * 4].copy_from_slice(&[lamp, lamp, lamp, 255].repeat(320 * 9));
        Frame { width: 320, height: 180, data, seq: 1, time: 0 }
    }

    fn after(light: Light, colour: [u8; 3]) -> [f32; 3] {
        std::array::from_fn(|i| (f32::from(colour[i]) / 255.0 * light.gain[i]).min(1.0).powf(light.gamma))
    }

    #[test]
    fn a_dark_room_is_lifted_and_a_good_one_left_alone() {
        let light = Light::measure(&room([40, 40, 40], 120));
        assert!(after(light, [40; 3])[1] > 0.3, "{light:?}");
        let good = Light::measure(&room([125, 125, 125], 240));
        assert!(good.gamma > 0.98 && good.gain.iter().all(|g| (g - 1.0).abs() < 0.03), "{good:?}");
    }

    #[test]
    fn a_yellow_light_is_evened_out() {
        let yellow = [140, 126, 112];
        let [r, _, b] = after(Light::measure(&room(yellow, 235)), yellow);
        assert!((r - b).abs() < 0.05, "{r} {b}");
    }

    #[test]
    fn a_vivid_wall_does_not_count_as_grey() {
        let light = Light::measure(&room([160, 60, 60], 0));
        assert!((light.gain[0] - light.gain[2]).abs() < 0.001, "{light:?}");
    }

    #[test]
    fn skin_is_followed_through_the_change() {
        let skin = [0.45, 0.58, 0.5];
        let same = Light::default().on_skin(skin);
        assert!(same.iter().zip(skin).all(|(a, b)| (a - b).abs() < 0.002), "{same:?}");
        let lifted = Light { gain: [1.2; 3], gamma: 0.8 }.on_skin(skin);
        assert!(lifted[2] > 0.6, "{lifted:?}");
    }

    fn run(framing: &mut Framing, face: Option<FaceBox>, seconds: f32) {
        for _ in 0..(seconds * 30.0) as u32 {
            framing.follow(face, true, 0.5, 1.0 / 30.0);
            let [x, y, size] = framing.view();
            assert!(x >= -0.0001 && y >= -0.0001 && x + size <= 1.0001 && y + size <= 1.0001, "{framing:?}");
        }
    }

    #[test]
    fn framing_follows_and_lets_go() {
        let mut framing = Framing::default();
        let corner = FaceBox { x: 0.8, y: 0.1, w: 0.12, h: 0.25 };
        run(&mut framing, Some(corner), 4.0);
        assert!(framing.size < 0.65 && framing.middle[0] > 0.6, "{framing:?}");
        let there = framing;
        run(&mut framing, Some(FaceBox { x: 0.81, ..corner }), 1.0);
        assert_eq!(framing.view(), there.view(), "a small move is ignored");
        run(&mut framing, None, 6.0);
        assert_eq!(framing.view(), [0.0, 0.0, 1.0]);
    }
}
