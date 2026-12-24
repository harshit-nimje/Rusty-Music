//! The accent colour of the cover, a film grain tile, and a beat level taken from the sound output.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::sync::atomic::{AtomicU32, Ordering};

pub const DEFAULT: (u8, u8, u8) = (255, 92, 53);

/// Strongest colourful tone of the cover, brightened so it reads on the dark background.
pub fn accent(pixels: &[Rgba8Pixel]) -> (u8, u8, u8) {
    let (mut r, mut g, mut b, mut total) = (0.0f32, 0.0, 0.0, 0.0);
    for p in pixels.iter().step_by(7) {
        let (max, min) = (p.r.max(p.g).max(p.b), p.r.min(p.g).min(p.b));
        let weight = ((max - min) as f32 / 255.0).powi(3);
        r += p.r as f32 * weight;
        g += p.g as f32 * weight;
        b += p.b as f32 * weight;
        total += weight;
    }
    if total < 0.05 {
        return DEFAULT;
    }
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max - min < 0.05 * max {
        return DEFAULT;
    }
    // Keep the hue, fix saturation and brightness.
    let saturation = ((max - min) / max).clamp(0.5, 0.75);
    let channel = |v: f32| (255.0 * (1.0 - saturation * (max - v) / (max - min))) as u8;
    (channel(r), channel(g), channel(b))
}

/// A small tile of faint noise, repeated over the window.
pub fn grain() -> slint::Image {
    let mut tile = SharedPixelBuffer::<Rgba8Pixel>::new(128, 128);
    let mut seed = 0x2545_f491u32;
    for p in tile.make_mut_slice() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let v = if seed & 1 == 0 { 0 } else { 255 };
        *p = Rgba8Pixel { r: v, g: v, b: v, a: (seed >> 24) as u8 / 20 };
    }
    slint::Image::from_rgba8(tile)
}

/// Loudest bass hit since the last read, 0..1000.
static HIT: AtomicU32 = AtomicU32::new(0);

pub fn take_hit() -> f32 {
    HIT.swap(0, Ordering::Relaxed) as f32 / 1000.0
}

/// Finds hits: low-passed loudness that jumps above its recent average.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Beat {
    low: f32,
    average: f32,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Beat {
    fn hit(&mut self, samples: &[f32]) -> f32 {
        let mut sum = 0.0;
        for s in samples {
            self.low += 0.02 * (s - self.low);
            sum += self.low * self.low;
        }
        let level = (sum / samples.len().max(1) as f32).sqrt();
        let hit = if self.average > 0.001 { ((level / self.average - 1.1) * 2.0).clamp(0.0, 1.0) } else { 0.0 };
        self.average += 0.05 * (level - self.average);
        hit
    }
}

/// WASAPI loopback: an input stream on the output device hears what is playing.
/// On its own thread because cpal and the window disagree about COM setup.
#[cfg(windows)]
pub fn listen() {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    std::thread::spawn(|| {
        let Some(device) = cpal::default_host().default_output_device() else { return };
        let Ok(config) = device.default_output_config() else { return };
        if config.sample_format() != cpal::SampleFormat::F32 {
            return;
        }
        let mut beat = Beat::default();
        let stream = device.build_input_stream(
            &config.into(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                HIT.fetch_max((beat.hit(data) * 1000.0) as u32, Ordering::Relaxed);
            },
            |e| eprintln!("beat capture: {e}"),
            None,
        );
        if let Ok(stream) = stream {
            if stream.play().is_ok() {
                loop {
                    std::thread::park();
                }
            }
        }
    });
}

#[cfg(not(windows))]
pub fn listen() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_follows_the_colour_and_greys_keep_the_default() {
        let flat = |r, g, b| vec![Rgba8Pixel { r, g, b, a: 255 }; 100];
        let (r, g, b) = accent(&flat(20, 40, 160));
        assert!(b == 255 && r < 100 && g < 120);
        assert_eq!(accent(&flat(90, 90, 90)), DEFAULT);
    }

    #[test]
    fn a_sudden_loud_block_is_a_hit() {
        let mut beat = Beat::default();
        for _ in 0..100 {
            beat.hit(&[0.1; 480]);
        }
        assert!(beat.hit(&[0.1; 480]) < 0.1);
        assert!(beat.hit(&[0.8; 480]) > 0.5);
    }
}
