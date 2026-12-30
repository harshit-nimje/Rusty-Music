//! Cover art: downloaded once, kept on disk, and the recent ones held decoded in memory.
use slint::{Rgba8Pixel, SharedPixelBuffer};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;
const LIMIT: usize = 240;
/// The disk cache is trimmed to this at startup, oldest first.
const DISK_LIMIT: u64 = 300 * 1024 * 1024;
/// Spotify's 640 px album covers carry this in their address.
const LARGE: &str = "ab67616d0000b273";
/// Larger downloads are shrunk to this many pixels a side.
const SIDE: u32 = 320;

/// The 640 px version of an album cover; other images are returned unchanged.
pub fn hq(url: &str) -> String {
    url.replace("ab67616d00001e02", LARGE).replace("ab67616d00004851", LARGE)
}

/// The 300 px version, so lists and the player share one cached file.
pub fn thumb(url: &str) -> String {
    url.replace(LARGE, "ab67616d00001e02").replace("ab67616d00004851", "ab67616d00001e02")
}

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
        let order: Arc<Mutex<VecDeque<String>>> = Default::default();
        std::thread::spawn(|| prune(&disk(), DISK_LIMIT));
        for _ in 0..4 {
            let order = order.clone();
            let (queue, cache, done) = (queue.clone(), cache.clone(), done.clone());
            std::thread::spawn(move || loop {
                let next = queue.lock().unwrap().recv();
                let Ok(url) = next else { break };
                match load(&url) {
                    Some(pixels) => {
                        {
                            let (mut cache, mut order) = (cache.lock().unwrap(), order.lock().unwrap());
                            cache.insert(url.clone(), Some(pixels.clone()));
                            order.push_back(url.clone());
                            while order.len() > LIMIT {
                                if let Some(old) = order.pop_front() {
                                    cache.remove(&old);
                                }
                            }
                        }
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
    let name: String = Sha256::digest(url.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let file = disk().join(name);
    let side = if url.contains(LARGE) { 640 } else { SIDE };
    if let Some(pixels) = std::fs::read(&file).ok().and_then(|b| decode(&b, side)) {
        return Some(pixels);
    }
    let mut res = ureq::get(url).call().ok()?;
    let bytes = res.body_mut().read_to_vec().ok()?;
    let pixels = decode(&bytes, side)?;
    // Written under another name first, so a half-written file is never read back.
    let part = file.with_extension("part");
    if std::fs::create_dir_all(disk()).and_then(|_| std::fs::write(&part, &bytes)).is_ok() {
        let _ = std::fs::rename(part, file);
    }
    Some(pixels)
}

fn disk() -> PathBuf {
    crate::store::data_dir().join("art")
}

fn decode(bytes: &[u8], side: u32) -> Option<Pixels> {
    let mut img = image::load_from_memory(bytes).ok()?;
    if img.width() > side || img.height() > side {
        img = img.thumbnail(side, side);
    }
    let img = img.to_rgba8();
    Some(Pixels::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

/// Deletes the oldest files until the folder fits in `limit` bytes.
fn prune(dir: &std::path::Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, path) in files {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_cover_sizes_and_trims_the_oldest() {
        let small = "https://i.scdn.co/image/ab67616d00001e02ff";
        assert_eq!(thumb(&hq(small)), small);
        assert!(hq(small).contains(LARGE));
        let dir = std::env::temp_dir().join(format!("rm-art-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), [0; 10]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("b"), [0; 10]).unwrap();
        prune(&dir, 10);
        assert!(!dir.join("a").exists() && dir.join("b").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
