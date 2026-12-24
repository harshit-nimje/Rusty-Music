//! Made-up library so the interface can be tried without an account.
use crate::api::{List, Song};

pub fn songs() -> Vec<Song> {
    [
        ("Paper Lanterns", "Mira Vale", "Night Market", 214),
        ("Copper Skies", "The Low Tides", "Harbour", 187),
        ("Slow Orbit", "Juno Park", "Satellite Days", 242),
        ("Monsoon Radio", "Arjun & the Static", "Rooftops", 201),
        ("Glasshouse", "Mira Vale", "Night Market", 176),
        ("Northbound", "Cedar Fields", "Long Way Home", 263),
        ("Soft Machines", "Oto", "Quiet Circuits", 198),
        ("Tangerine Hour", "Juno Park", "Satellite Days", 225),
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
    })
    .collect()
}

pub fn lists() -> Vec<List> {
    ["Night Market", "Harbour", "Rooftops"]
        .iter()
        .map(|name| List {
            name: name.to_string(),
            info: "Demo playlist".into(),
            id: format!("demo:{name}"),
            art_url: format!("demo:{name}"),
        })
        .collect()
}
