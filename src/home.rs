//! What the home page shows, built only from the listener's own history and library.
use crate::api::{self, Api, List, Song};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub enum Item {
    Song(Song),
    List(List),
}

#[derive(Clone)]
pub struct Shelf {
    pub title: &'static str,
    pub items: Vec<Item>,
}

fn shelf_of_songs(title: &'static str, songs: Vec<Song>) -> Shelf {
    Shelf { title, items: songs.into_iter().map(Item::Song).collect() }
}

fn shelf_of_lists(title: &'static str, lists: Vec<List>) -> Shelf {
    Shelf { title, items: lists.into_iter().map(Item::List).collect() }
}

/// A different starting point each day, so the picks do not go stale.
fn todays_picks(mut lists: Vec<List>) -> Vec<List> {
    let day = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400);
    let len = lists.len();
    if len > 0 {
        lists.rotate_left(day as usize % len);
    }
    lists.truncate(12);
    lists
}

fn build(recent: Vec<Song>, played_ids: &[String], top: Vec<Song>, lists: Vec<List>) -> Vec<Shelf> {
    let played = played_ids.iter().filter_map(|id| lists.iter().find(|l| &l.id == id).cloned()).collect();
    let made: Vec<List> = lists.iter().filter(|l| l.owner == api::MADE_BY_SPOTIFY).cloned().collect();
    let mut shelves = vec![
        shelf_of_lists("Made for you", made),
        shelf_of_lists("Jump back in", played),
        shelf_of_songs("Recently played", api::unique(recent)),
        shelf_of_songs("On repeat this month", top),
        shelf_of_lists("Picked from your library", todays_picks(lists)),
    ];
    shelves.retain(|s| !s.items.is_empty());
    shelves
}

/// Each part may fail on its own; the page shows whatever arrived.
pub fn fetch(api: &Api) -> Result<(Vec<Shelf>, Option<String>), String> {
    let history = api.get("/me/player/recently-played?limit=50");
    let top = api.get("/me/top/tracks?limit=20&time_range=short_term");
    let lists = api.get("/me/playlists?limit=50");
    let problem = [&history, &top, &lists].into_iter().find_map(|r| r.as_ref().err().cloned());
    let history = history.unwrap_or_default();
    let played = api::recent_playlist_ids(&history["items"]);
    let mut lists = api::lists(&lists.unwrap_or_default()["items"]);
    // Mixes played lately but missing from the library listing. Spotify's own IDs start "37i9".
    let missing: Vec<&String> =
        played.iter().filter(|id| id.starts_with("37i9") && !lists.iter().any(|l| &l.id == *id)).take(8).collect();
    lists.extend(missing.into_iter().filter_map(|id| api::embed_card(id)));
    let shelves = build(api::songs(&history["items"]), &played, api::songs(&top.unwrap_or_default()["items"]), lists);
    match problem {
        Some(e) if shelves.is_empty() => Err(e),
        Some(_) => Ok((shelves, Some("Some rows are missing. Log out and connect again.".into()))),
        None => Ok((shelves, None)),
    }
}

pub fn demo() -> Vec<Shelf> {
    let songs = crate::demo::songs();
    let lists = crate::demo::lists();
    let ids: Vec<String> = lists.iter().map(|l| l.id.clone()).collect();
    let mut top = songs.clone();
    top.reverse();
    build(songs, &ids, top, lists)
}
