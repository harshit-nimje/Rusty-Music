//! Keeps the Client ID and refresh token in Windows Credential Manager.
use crate::api::{Artist, Song};
use serde_json::{json, Value};
use std::path::PathBuf;

/// `%LOCALAPPDATA%\\Rusty Music`. A folder left by the old name is moved over once.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let (new, old) = (base.join("Rusty Music"), base.join("Rustify"));
    if !new.exists() && old.exists() {
        let _ = std::fs::rename(old, &new);
    }
    new
}

#[cfg(windows)]
pub fn load() -> Option<(String, String)> {
    let read = |name| keyring::Entry::new(name, "session").ok()?.get_password().ok();
    let text = read("Rusty Music").or_else(|| read("Rustify"))?;
    let (id, refresh) = text.split_once('\n')?;
    Some((id.into(), refresh.into()))
}

#[cfg(windows)]
pub fn save(client_id: &str, refresh: &str) {
    if let Ok(entry) = keyring::Entry::new("Rusty Music", "session") {
        let _ = entry.set_password(&format!("{client_id}\n{refresh}"));
    }
}

#[cfg(windows)]
pub fn forget() {
    for name in ["Rusty Music", "Rustify"] {
        if let Ok(entry) = keyring::Entry::new(name, "session") {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(not(windows))]
pub fn load() -> Option<(String, String)> {
    None
}
#[cfg(not(windows))]
pub fn save(_: &str, _: &str) {}
#[cfg(not(windows))]
pub fn forget() {}

/// The last queue and position, so a restart carries on where it stopped.
pub fn save_session(songs: &[Song], at: usize, position: u64) {
    // shortcut: keeps 200 songs around the current one; raise if long queues matter.
    let start = at.saturating_sub(20);
    let rows: Vec<Value> = songs.iter().skip(start).take(200).map(to_json).collect();
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(data_dir().join("queue.json"), json!({ "at": at - start, "ms": position, "songs": rows }).to_string());
}

pub fn load_session() -> Option<(Vec<Song>, usize, u64)> {
    let v: Value = serde_json::from_slice(&std::fs::read(data_dir().join("queue.json")).ok()?).ok()?;
    let songs: Vec<Song> = v["songs"].as_array()?.iter().map(from_json).collect();
    let at = v["at"].as_u64()? as usize;
    (at < songs.len()).then(|| (songs, at, v["ms"].as_u64().unwrap_or(0)))
}

pub fn forget_session() {
    let _ = std::fs::remove_file(data_dir().join("queue.json"));
}

fn to_json(s: &Song) -> Value {
    let people: Vec<Value> = s.artists.iter().map(|a| json!([a.name, a.id])).collect();
    json!([s.title, s.artist, s.album, s.ms, s.uri, s.art_url, s.album_id, s.artist_id, people])
}

fn from_json(v: &Value) -> Song {
    let text = |i: usize| v[i].as_str().unwrap_or_default().to_string();
    Song {
        title: text(0),
        artist: text(1),
        album: text(2),
        ms: v[3].as_u64().unwrap_or(0),
        uri: text(4),
        art_url: text(5),
        album_id: text(6),
        artist_id: text(7),
        artists: v[8]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| Artist { name: a[0].as_str().unwrap_or_default().into(), id: a[1].as_str().unwrap_or_default().into() })
            .collect(),
    }
}

/// Player choices kept between runs: volume, shuffle, repeat, aura, autoplay.
pub fn load_prefs() -> serde_json::Value {
    std::fs::read(data_dir().join("prefs.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_prefs(prefs: serde_json::Value) {
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(data_dir().join("prefs.json"), prefs.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_survives_the_round_trip() {
        let s = Song { title: "t".into(), ms: 5, uri: "u".into(), artist_id: "a".into(), ..Default::default() };
        assert_eq!(from_json(&to_json(&s)), s);
    }
}
