//! The accent colour of the cover, a film grain tile, the drifting glow and a beat tracker fed by the sound output.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::sync::atomic::{AtomicU32, Ordering};

pub const DEFAULT: (u8, u8, u8) = (255, 92, 53);
/// Black and white covers get a black and white theme.
pub const MONO: (u8, u8, u8) = (226, 226, 226);

/// Strongest colourful tone of the cover, brightened so it reads on the dark background.
pub fn accent(pixels: &[Rgba8Pixel]) -> (u8, u8, u8) {
    let (mut r, mut g, mut b, mut total) = (0.0f32, 0.0, 0.0, 0.0);
    let (mut seen, mut vivid) = (0u32, 0u32);
    for p in pixels.iter().step_by(7) {
        let (max, min) = (p.r.max(p.g).max(p.b), p.r.min(p.g).min(p.b));
        seen += 1;
        vivid += (max - min > 40) as u32;
        let weight = ((max - min) as f32 / 255.0).powi(3);
        r += p.r as f32 * weight;
        g += p.g as f32 * weight;
        b += p.b as f32 * weight;
        total += weight;
    }
    if seen == 0 {
        return DEFAULT;
    }
    // Under 3% of the picture with any real colour reads as monochrome.
    if vivid * 100 < seen * 3 || total < 0.05 {
        return MONO;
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

/// How the glow behaves for a kind of music.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mood {
    /// How fast the glow drifts.
    pub speed: f32,
    /// How far it swells on a beat.
    pub swell: f32,
    /// Hue of the two companion colours, in degrees away from the cover's.
    pub turn: f32,
}

impl Default for Mood {
    fn default() -> Mood {
        Mood { speed: 0.7, swell: 0.6, turn: 24.0 }
    }
}

/// Artists carry genres like "melodic techno" or "filmi"; the first family that matches wins.
pub fn mood(genres: &[String]) -> Mood {
    const FAMILIES: [(&[&str], Mood); 6] = [
        (&["ambient", "classical", "lo-fi", "lofi", "sleep", "piano", "devotional", "ghazal", "sufi", "carnatic"], Mood { speed: 0.35, swell: 0.3, turn: -30.0 }),
        (&["jazz", "soul", "blues", "acoustic", "folk", "singer-songwriter"], Mood { speed: 0.5, swell: 0.4, turn: 30.0 }),
        (&["metal", "punk", "rock", "grunge", "hardcore"], Mood { speed: 1.0, swell: 0.85, turn: -18.0 }),
        (&["edm", "house", "techno", "trance", "dubstep", "drum and bass", "electro", "dance"], Mood { speed: 1.15, swell: 1.0, turn: 55.0 }),
        (&["hip hop", "hip-hop", "rap", "trap", "phonk", "drill"], Mood { speed: 0.75, swell: 0.95, turn: -40.0 }),
        (&["pop", "indie", "bollywood", "filmi", "r&b"], Mood { speed: 0.7, swell: 0.65, turn: 36.0 }),
    ];
    let all = genres.join(" ").to_lowercase();
    FAMILIES.iter().find(|(words, _)| words.iter().any(|w| all.contains(w))).map_or_else(Mood::default, |f| f.1)
}

/// Turns the hue, keeping greys grey.
pub fn turn(c: (u8, u8, u8), degrees: f32) -> (u8, u8, u8) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let third = (1.0 - cos) / 3.0;
    let side = sin / 3.0f32.sqrt();
    let (a, b, d) = (cos + third, third - side, third + side);
    let (r, g, bl) = (c.0 as f32, c.1 as f32, c.2 as f32);
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    (byte(a * r + b * g + d * bl), byte(d * r + a * g + b * bl), byte(b * r + d * g + a * bl))
}

pub const BLOBS: usize = 4;

/// Where one soft patch of light is, as fractions of the window.
#[derive(Clone, Copy, Default)]
pub struct Blob {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub light: f32,
}

/// Each song scatters the patches differently, and they glide to their new places.
#[derive(Default)]
pub struct Scene {
    /// Home x, home y, size, two drift rates and a starting angle for every patch.
    now: [[f32; 6]; BLOBS],
    goal: [[f32; 6]; BLOBS],
}

impl Scene {
    pub fn reseed(&mut self, song: &str) {
        let mut seed = song.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(16_777_619)) | 1;
        let mut next = move |low: f32, high: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            low + (high - low) * (seed % 1000) as f32 / 1000.0
        };
        // One patch per corner, so they never all pile up.
        const CORNERS: [(f32, f32); BLOBS] = [(0.15, 0.82), (0.84, 0.18), (0.78, 0.86), (0.2, 0.2)];
        let first = self.goal[0][2] == 0.0;
        for (i, (x, y)) in CORNERS.into_iter().enumerate() {
            let size = if i == 0 { next(0.8, 1.0) } else { next(0.45, 0.75) };
            self.goal[i] = [x + next(-0.12, 0.12), y + next(-0.12, 0.12), size, next(0.45, 1.0), next(0.4, 0.9), next(0.0, std::f32::consts::TAU)];
        }
        if first {
            self.now = self.goal;
        }
    }

    pub fn frame(&mut self, time: f32, beat: f32, mood: Mood) -> [Blob; BLOBS] {
        let mut out = [Blob::default(); BLOBS];
        for (i, blob) in out.iter_mut().enumerate() {
            for (now, goal) in self.now[i].iter_mut().zip(self.goal[i]) {
                *now += (goal - *now) * 0.015;
            }
            let [x, y, size, fx, fy, angle] = self.now[i];
            let pulse = beat * mood.swell;
            *blob = Blob {
                x: x + 0.11 * (time * fx + angle).sin(),
                y: y + 0.13 * (time * fy + angle * 1.7).cos(),
                size: size * (1.0 + 0.1 * pulse),
                light: 0.55 + 0.35 * pulse,
            };
        }
        out
    }
}

/// Strongest beat since the last read, 0..1000.
static HIT: AtomicU32 = AtomicU32::new(0);

pub fn take_hit() -> f32 {
    HIT.swap(0, Ordering::Relaxed) as f32 / 1000.0
}

/// Onset strengths per second, and how many are remembered (six seconds).
const HOPS: f32 = 86.0;
const HISTORY: usize = 516;

/// Finds the tempo from the rhythm of sudden rises in bass and mids, then keeps time with it.
#[cfg_attr(not(windows), allow(dead_code))]
struct Beat {
    channels: usize,
    hop: usize,
    low_step: f32,
    mid_step: f32,
    low: f32,
    mid: f32,
    sum_low: f32,
    sum_mid: f32,
    filled: usize,
    last_low: f32,
    last_mid: f32,
    onsets: std::collections::VecDeque<f32>,
    /// Hops between beats; zero while no steady rhythm is heard.
    period: f32,
    until_beat: f32,
    since_pulse: u32,
    hops: usize,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Beat {
    fn new(rate: f32, channels: usize) -> Beat {
        let step = |cutoff: f32| 1.0 - (-std::f32::consts::TAU * cutoff / rate).exp();
        Beat {
            channels: channels.max(1),
            hop: (rate / HOPS) as usize,
            low_step: step(150.0),
            mid_step: step(2500.0),
            low: 0.0,
            mid: 0.0,
            sum_low: 0.0,
            sum_mid: 0.0,
            filled: 0,
            last_low: 0.0,
            last_mid: 0.0,
            onsets: std::collections::VecDeque::with_capacity(HISTORY + 1),
            period: 0.0,
            until_beat: 0.0,
            since_pulse: 0,
            hops: 0,
        }
    }

    /// Takes interleaved samples and returns the strongest pulse among them, 0..1.
    fn feed(&mut self, samples: &[f32]) -> f32 {
        let mut pulse = 0.0f32;
        for frame in samples.chunks_exact(self.channels) {
            let s = frame.iter().sum::<f32>() / self.channels as f32;
            self.low += self.low_step * (s - self.low);
            self.mid += self.mid_step * (s - self.mid);
            self.sum_low += self.low * self.low;
            self.sum_mid += (self.mid - self.low) * (self.mid - self.low);
            self.filled += 1;
            if self.filled >= self.hop {
                pulse = pulse.max(self.step());
            }
        }
        pulse
    }

    fn step(&mut self) -> f32 {
        let loud = |sum: f32| (1.0 + 30.0 * (sum / self.hop as f32).sqrt()).ln();
        let (low, mid) = (loud(self.sum_low), loud(self.sum_mid));
        let onset = (low - self.last_low).max(0.0) + 0.5 * (mid - self.last_mid).max(0.0);
        (self.last_low, self.last_mid, self.sum_low, self.sum_mid, self.filled) = (low, mid, 0.0, 0.0, 0);
        // Compare with the last second before adding this one.
        let recent = self.onsets.len().min(HOPS as usize);
        let mean = self.onsets.iter().rev().take(recent).sum::<f32>() / recent.max(1) as f32;
        let spread = (self.onsets.iter().rev().take(recent).map(|o| (o - mean) * (o - mean)).sum::<f32>() / recent.max(1) as f32).sqrt();
        let sharp = recent > 20 && onset > 0.08 && onset > mean + 1.5 * spread;
        self.onsets.push_back(onset);
        if self.onsets.len() > HISTORY {
            self.onsets.pop_front();
        }
        self.hops += 1;
        if self.hops.is_multiple_of(43) {
            self.period = self.tempo();
        }
        self.since_pulse += 1;
        self.until_beat -= 1.0;
        let strength = (0.45 + onset * 0.5).min(1.0);
        if self.period == 0.0 {
            // No steady rhythm: follow the hits themselves, gently.
            if sharp && self.since_pulse as f32 > HOPS * 0.25 {
                self.since_pulse = 0;
                return strength * 0.7;
            }
            return 0.0;
        }
        let near = self.period * 0.18;
        // A hit close to where a beat is due sets the clock; off-beat hits are ignored.
        if sharp && (self.until_beat <= near || self.until_beat >= self.period - near) {
            self.until_beat = self.period;
            if self.since_pulse as f32 > self.period * 0.5 {
                self.since_pulse = 0;
                return strength;
            }
            return 0.0;
        }
        if self.until_beat <= -near {
            // The beat passed quietly; keep time.
            self.until_beat += self.period;
            if mean > 0.01 {
                self.since_pulse = 0;
                return 0.3;
            }
        }
        0.0
    }

    /// The gap between beats that the onsets repeat at, between 60 and 180 per minute.
    fn tempo(&self) -> f32 {
        if self.onsets.len() < HISTORY / 2 {
            return 0.0;
        }
        let mean = self.onsets.iter().sum::<f32>() / self.onsets.len() as f32;
        let x: Vec<f32> = self.onsets.iter().map(|o| o - mean).collect();
        let at = |lag: usize| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>() / (x.len() - lag) as f32;
        let power = at(0);
        if power < 1e-5 {
            return 0.0;
        }
        // Lean towards 120, so half and double tempo lose ties.
        let weight = |lag: f32| (-0.5 * ((lag / (HOPS / 2.0)).log2() / 0.9).powi(2)).exp();
        // A hit rarely lands on a whole number of hops, so neighbouring lags are read together.
        let around = |lag: usize| at(lag - 1).max(0.0) * 0.5 + at(lag) + at(lag + 1).max(0.0) * 0.5;
        let (lag, score) = ((HOPS / 3.0) as usize..=HOPS as usize)
            .map(|lag| (lag, around(lag) * weight(lag as f32)))
            .fold((0, 0.0f32), |best, c| if c.1 > best.1 { c } else { best });
        if lag == 0 || score < power * 0.15 {
            return 0.0;
        }
        // Weigh the neighbours for a period between whole hops.
        let (a, b, c) = (at(lag - 1).max(0.0), at(lag).max(0.0), at(lag + 1).max(0.0));
        lag as f32 + (c - a) / (a + b + c).max(1e-9)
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
        let mut beat = Beat::new(config.sample_rate().0 as f32, config.channels() as usize);
        let stream = device.build_input_stream(
            &config.into(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                HIT.fetch_max((beat.feed(data) * 1000.0) as u32, Ordering::Relaxed);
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

    fn flat(r: u8, g: u8, b: u8) -> Vec<Rgba8Pixel> {
        vec![Rgba8Pixel { r, g, b, a: 255 }; 100]
    }

    #[test]
    fn accent_follows_the_colour_and_greys_go_monochrome() {
        let (r, g, b) = accent(&flat(20, 40, 160));
        assert!(b == 255 && r < 100 && g < 120);
        assert_eq!(accent(&flat(90, 90, 90)), MONO);
        assert_eq!(turn(MONO, 55.0), MONO);
    }

    #[test]
    fn genres_set_the_mood() {
        let of = |g: &str| mood(&[g.to_string()]);
        assert!(of("melodic techno").speed > of("ambient").speed);
        assert_eq!(mood(&[]), Mood::default());
    }

    #[test]
    fn keeps_time_with_a_steady_kick() {
        const RATE: usize = 44_100;
        let mut beat = Beat::new(RATE as f32, 2);
        let mut pulses = Vec::new();
        // Twelve seconds of a 60 Hz kick twice a second, in blocks as a sound card sends them.
        let audio: Vec<f32> = (0..RATE * 12)
            .flat_map(|i| {
                let into = (i % (RATE / 2)) as f32 / RATE as f32;
                let s = 0.8 * (-into * 30.0).exp() * (into * 60.0 * std::f32::consts::TAU).sin();
                [s, s]
            })
            .collect();
        for (n, block) in audio.chunks(960).enumerate() {
            if beat.feed(block) > 0.0 {
                pulses.push(n as f32 * 480.0 / RATE as f32);
            }
        }
        assert!((beat.period - HOPS / 2.0).abs() < 1.5, "period {}", beat.period);
        let late = pulses.iter().filter(|t| **t > 6.0).count();
        assert!((11..=13).contains(&late), "{late} pulses in the last six seconds");
    }
}
