//! Cover art: downloaded on demand by a few workers and cached in memory.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;
const LIMIT: usize = 160;
/// Larger downloads are shrunk to this many pixels a side.
const SIDE: u32 = 320;

pub struct Art {
    cache: Arc<Mutex<HashMap<String, Option<Pixels>>>>,
    jobs: Sender<String>,
}

impl Art {
    pub fn new(done: impl Fn(String, Pixels) + Send + Sync + 'static) -> Art {
        let cache: Arc<Mutex<HashMap<String, Option<Pixels>>>> = Default::default();
        let (jobs, queue) = channel::<String>();
        let queue = Arc::new(Mutex::new(queue));
        let done = Arc::new(done);
        for _ in 0..2 {
            let (queue, cache, done) = (queue.clone(), cache.clone(), done.clone());
            std::thread::spawn(move || loop {
                let next = queue.lock().unwrap().recv();
                let Ok(url) = next else { break };
                match load(&url) {
                    Some(pixels) => {
                        cache.lock().unwrap().insert(url.clone(), Some(pixels.clone()));
                        done(url, pixels);
                    }
                    None => {
                        cache.lock().unwrap().remove(&url);
                    }
                }
            });
        }
        Art { cache, jobs }
    }

    /// Returns the image if cached, otherwise queues it.
    pub fn get(&self, url: &str) -> Option<Pixels> {
        if url.is_empty() {
            return None;
        }
        let mut cache = self.cache.lock().unwrap();
        match cache.get(url) {
            Some(found) => found.clone(),
            None => {
                if cache.len() >= LIMIT {
                    // Keep the in-flight markers so nothing is downloaded twice.
                    cache.retain(|_, v| v.is_none());
                }
                cache.insert(url.to_string(), None);
                let _ = self.jobs.send(url.to_string());
                None
            }
        }
    }
}

fn load(url: &str) -> Option<Pixels> {
    if let Some(name) = url.strip_prefix("demo:") {
        return Some(generated(name));
    }
    let mut res = ureq::get(url).call().ok()?;
    let bytes = res.body_mut().read_to_vec().ok()?;
    let mut img = image::load_from_memory(&bytes).ok()?;
    if img.width() > SIDE || img.height() > SIDE {
        img = img.thumbnail(SIDE, SIDE);
    }
    let img = img.to_rgba8();
    Some(Pixels::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

/// Simple original artwork for demo mode: two colours and a circle.
fn generated(name: &str) -> Pixels {
    let seed = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let palette = [[255u8, 92, 53], [244, 190, 76], [66, 126, 140], [126, 84, 160], [208, 71, 104], [92, 134, 92]];
    let a = palette[seed as usize % palette.len()];
    let b = palette[(seed as usize / 7 + 3) % palette.len()];
    let mut out = Pixels::new(256, 256);
    for (i, p) in out.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i % 256) as i32, (i / 256) as i32);
        let (dx, dy) = (x - 90 - (seed % 80) as i32, y - 150);
        let c = if dx * dx + dy * dy < 80 * 80 { b } else { a };
        let shade = 255 - (y / 3) as u32;
        let s = |v: u8| (v as u32 * shade / 255) as u8;
        *p = Rgba8Pixel { r: s(c[0]), g: s(c[1]), b: s(c[2]), a: 255 };
    }
    out
}
