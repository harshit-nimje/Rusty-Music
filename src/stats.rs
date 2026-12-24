//! Listening stats for what was played in this app, kept in one small JSON file.
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// A play counts once a song has been heard this long.
const COUNTS_AFTER: u64 = 30_000;

#[derive(Default)]
pub struct Stats {
    pub ms: u64,
    pub songs: HashMap<String, u64>,
    pub artists: HashMap<String, u64>,
    current: String,
    heard: u64,
}

fn file() -> PathBuf {
    crate::store::data_dir().join("stats.json")
}

fn counts(v: &Value) -> HashMap<String, u64> {
    v.as_object().into_iter().flatten().filter_map(|(k, n)| Some((k.clone(), n.as_u64()?))).collect()
}

impl Stats {
    pub fn load() -> Stats {
        let v: Value = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Stats { ms: v["ms"].as_u64().unwrap_or(0), songs: counts(&v["songs"]), artists: counts(&v["artists"]), ..Default::default() }
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(crate::store::data_dir());
        let _ = std::fs::write(file(), json!({ "ms": self.ms, "songs": self.songs, "artists": self.artists }).to_string());
    }

    /// Adds listening time. Returns true when this tick counted a new play.
    pub fn tick(&mut self, uri: &str, title: &str, artist: &str, ms: u64) -> bool {
        if self.current != uri {
            self.current = uri.into();
            self.heard = 0;
        }
        let before = self.heard;
        self.heard += ms;
        self.ms += ms;
        let counted = before < COUNTS_AFTER && self.heard >= COUNTS_AFTER;
        if counted {
            *self.songs.entry(format!("{title} · {artist}")).or_default() += 1;
            *self.artists.entry(artist.split(", ").next().unwrap_or(artist).into()).or_default() += 1;
        }
        counted
    }
}

/// The five biggest entries, ties in name order.
pub fn top(map: &HashMap<String, u64>) -> Vec<(String, u64)> {
    let mut all: Vec<(String, u64)> = map.iter().map(|(k, n)| (k.clone(), *n)).collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all.truncate(5);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_one_play_after_thirty_seconds() {
        let mut s = Stats::default();
        assert!(!s.tick("a", "T", "A, B", 29_000));
        assert!(s.tick("a", "T", "A, B", 2_000));
        assert!(!s.tick("a", "T", "A, B", 60_000));
        assert_eq!(top(&s.artists), [("A".to_string(), 1)]);
        assert_eq!(s.ms, 91_000);
    }
}
