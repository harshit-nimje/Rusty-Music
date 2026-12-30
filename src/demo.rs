//! Made-up library so the interface can be tried without an account.
use crate::api::{Artist, List, Song};

pub fn songs() -> Vec<Song> {
    [
        ("Paper Lanterns", "Mira Vale", "Night Market", 214),
        ("Copper Skies", "The Low Tides", "Harbour", 187),
        ("Slow Orbit", "Juno Park", "Satellite Days", 242),
        ("Monsoon Radio", "Arjun & the Static", "Rooftops", 201),
        ("Glasshouse", "Mira Vale", "Night Market", 176),
        ("Northbound", "Cedar Fields", "Long Way Home", 263),
        ("Soft Machines", "Oto", "Quiet Circuits", 198),
        ("Tangerine Hour", "Juno Park, Mira Vale", "Satellite Days", 225),
        ("Undertow", "The Low Tides", "Harbour", 209),
        ("Last Train, Window Seat", "Arjun & the Static", "Rooftops", 231),
    ]
    .iter()
    .enumerate()
    .map(|(i, (title, artist, album, secs))| Song {
        title: title.to_string(),
        artist: artist.to_string(),
        album: album.to_string(),
        ms: secs * 1000,
        uri: format!("demo:{i}"),
        art_url: format!("demo:{album}"),
        album_id: format!("demo:{album}"),
        artist_id: format!("demo:{}", artist.split(", ").next().unwrap_or(artist)),
        artists: artist.split(", ").map(|name| Artist { name: name.into(), id: format!("demo:{name}") }).collect(),
    })
    .collect()
}

pub fn lists() -> Vec<List> {
    ["Night Market", "Harbour", "Rooftops"]
        .iter()
        .map(|name| List {
            kind: Default::default(),
            owner: "me".into(),
            collaborative: false,
            name: name.to_string(),
            info: "Demo playlist".into(),
            id: format!("demo:{name}"),
            art_url: format!("demo:{name}"),
        })
        .collect()
}

/// Placeholder lines written for the demo, with word timing on the first two.
/// The rest light up a line at a time.
pub const LYRICS: &str = "[00:01.00]<00:01.00>This <00:01.50>is <00:01.90>a <00:02.20>demo <00:03.00>line
[00:04.00]<00:04.00>Every <00:04.80>word <00:05.40>lights <00:06.10>in <00:06.40>turn
[00:08.00]Your own lyric files go here
[00:12.00]Line timing works as well
[00:16.00]A line without word times lights at once
[00:20.00]The page scrolls as you listen
[00:25.00]Press escape to close it
";
