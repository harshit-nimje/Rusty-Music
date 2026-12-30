//! Artist, album, search and library pages, plus the picks that keep music going.
use crate::api::{self, Api, Kind, List, Song};
use serde_json::Value;

/// What a page shows: songs, or cards that open something.
pub enum Found {
    Songs(Vec<Song>),
    Lists(Vec<List>),
}

/// Search tabs: songs, artists, albums, playlists.
pub fn search(api: &Api, query: &str, tab: i32) -> Result<Found, String> {
    Ok(match tab {
        1 => Found::Lists(api::artists(&api.search("artist", query, 2)?)),
        2 => Found::Lists(api::albums(&api.search("album", query, 2)?)),
        3 => Found::Lists(api::lists(&Value::Array(api.search("playlist", query, 2)?))),
        _ => Found::Songs(api::songs(&Value::Array(api.search("track", query, 3)?))),
    })
}

/// Library tabs: playlists, saved albums, followed artists.
pub fn library(api: &Api, tab: i32) -> Result<Vec<List>, String> {
    Ok(match tab {
        1 => api::albums(&api.all("/me/albums?", 500)?),
        // shortcut: first 50 followed artists; this endpoint pages by cursor, add that if needed.
        2 => api::artists(api.get("/me/following?type=artist&limit=50")?["artists"]["items"].as_array().map_or(&[], Vec::as_slice)),
        _ => api::lists(&Value::Array(api.all("/me/playlists?", 500)?)),
    })
}

/// Top-tracks was removed from the API, so an artist's songs come from search.
fn by_artist(api: &Api, name: &str, id: &str, pages: usize) -> Result<Vec<Song>, String> {
    let found = api.search("track", &format!("artist:\"{}\"", name.replace('"', "")), pages)?;
    let songs = api::songs(&Value::Array(found));
    Ok(songs.into_iter().filter(|s| id.is_empty() || s.artist_id == id).collect())
}

/// Everything an artist page shows, asked for when it opens and kept nowhere.
pub struct Profile {
    pub artist: List,
    pub genres: Vec<String>,
    pub songs: Vec<Song>,
    /// Albums, singles and features.
    pub releases: [Vec<List>; 3],
}

pub const RELEASES: [(&str, &str); 3] = [("Albums", "album"), ("Singles and EPs", "single"), ("Appears on", "appears_on")];

pub fn genres(info: &Value) -> Vec<String> {
    info["genres"].as_array().into_iter().flatten().filter_map(|g| g.as_str().map(String::from)).collect()
}

/// `list.id` may be empty when only the name is known (the local stats page).
pub fn artist(api: &Api, list: &List) -> Result<Profile, String> {
    let id = if list.id.is_empty() {
        let found = api.search("artist", &list.name, 1)?;
        found.first().and_then(|a| a["id"].as_str()).ok_or("Artist not found.")?.to_string()
    } else {
        list.id.clone()
    };
    let info = api.get(&format!("/artists/{id}"))?;
    let artist = api::artists(std::slice::from_ref(&info)).pop().ok_or("Artist not found.")?;
    let songs = by_artist(api, &artist.name, &artist.id, 2)?;
    // One group failing should not blank the page.
    let releases = RELEASES.map(|(_, group)| {
        let mut all = Vec::new();
        // This endpoint allows 10 a page.
        for offset in [0, 10] {
            let Ok(v) = api.get(&format!("/artists/{id}/albums?include_groups={group}&limit=10&offset={offset}")) else { break };
            all.extend(v["items"].as_array().cloned().unwrap_or_default());
            if v["next"].is_null() {
                break;
            }
        }
        api::albums(&all)
    });
    Ok(Profile { genres: genres(&info), artist, songs, releases })
}

pub fn album(api: &Api, id: &str) -> Result<(List, Vec<Song>), String> {
    let info = api.get(&format!("/albums/{id}"))?;
    let full = api::albums(std::slice::from_ref(&info)).pop().ok_or("Album not found.")?;
    // Album tracks come without their album, so put it back for the cover and "Go to album".
    let album = serde_json::json!({ "id": id, "name": info["name"], "images": info["images"] });
    let mut items = api.all(&format!("/albums/{id}/tracks?"), 500)?;
    for item in &mut items {
        item["album"] = album.clone();
    }
    Ok((full, api::songs(&Value::Array(items))))
}

/// Songs to keep playing with: mostly the same artist, one favourite after every third.
pub fn mix(same: Vec<Song>, favourites: Vec<Song>) -> Vec<Song> {
    let mut favourites = favourites.into_iter();
    let mut out = Vec::new();
    for (i, song) in same.into_iter().enumerate() {
        out.push(song);
        if i % 3 == 2 {
            out.extend(favourites.next());
        }
    }
    out.extend(favourites);
    out.truncate(25);
    out
}

pub fn radio(api: &Api, seed: &Song) -> Result<Vec<Song>, String> {
    let name = seed.artist.split(", ").next().unwrap_or_default();
    let same = by_artist(api, name, &seed.artist_id, 2)?;
    let top = api.get("/me/top/tracks?limit=20&time_range=medium_term").unwrap_or_default();
    Ok(mix(same, api::songs(&top["items"])))
}

/// Filter by text, then sort: 0 as given, 1 title, 2 artist, 3 album, 4 length.
pub fn refine(songs: &[Song], needle: &str, sort: i32) -> Vec<Song> {
    let needle = needle.trim().to_lowercase();
    let mut out: Vec<Song> = songs
        .iter()
        .filter(|s| needle.is_empty() || format!("{} {} {}", s.title, s.artist, s.album).to_lowercase().contains(&needle))
        .cloned()
        .collect();
    match sort {
        1 => out.sort_by_key(|s| s.title.to_lowercase()),
        2 => out.sort_by_key(|s| s.artist.to_lowercase()),
        3 => out.sort_by_key(|s| s.album.to_lowercase()),
        4 => out.sort_by_key(|s| s.ms),
        _ => {}
    }
    out
}

/// The heart button only makes sense for albums and artists.
pub fn can_save(list: &List) -> bool {
    list.kind != Kind::Playlist
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str, artist: &str, ms: u64) -> Song {
        Song { title: title.into(), artist: artist.into(), ms, uri: title.into(), ..Default::default() }
    }

    #[test]
    fn refine_filters_then_sorts() {
        let all = [song("b", "Zed", 1), song("a", "Zed", 2), song("c", "Other", 3)];
        let names: Vec<String> = refine(&all, "zed", 1).into_iter().map(|s| s.title).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(refine(&all, "", 0).len(), 3);
    }

    #[test]
    fn mix_slips_a_favourite_in_after_every_third() {
        let same = (0..4).map(|i| song(&format!("s{i}"), "", 0)).collect();
        let names: Vec<String> = mix(same, vec![song("f", "", 0)]).into_iter().map(|s| s.title).collect();
        assert_eq!(names, ["s0", "s1", "s2", "f", "s3"]);
    }
}
