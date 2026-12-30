#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod art;
mod aura;
mod audio;
mod browse;
mod demo;
mod home;
mod lyrics;
mod queue;
mod stats;
mod store;

use api::{Api, Artist, Kind, List, Song};
use browse::Found;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

slint::include_modules!();

struct Playback {
    position: u64,
    duration: u64,
    since: Instant,
    paused: bool,
    device: String,
}

struct Shared {
    api: Api,
    callback: Mutex<Receiver<String>>,
    play: Mutex<Playback>,
    songs: Mutex<Vec<Song>>,
    lists: Mutex<Vec<List>>,
    shelves: Mutex<Vec<home::Shelf>>,
    queue: Mutex<queue::Queue>,
    /// The queue changed while paused and still has to reach Spotify.
    dirty: AtomicBool,
    /// The open playlist, for renaming and reordering.
    open: Mutex<List>,
    me: Mutex<String>,
    /// Plays heard in this app, counted on this PC for the local half of the stats page.
    stats: Mutex<stats::Stats>,
    art: art::Art,
    audio: Mutex<Option<audio::Audio>>,
    generation: AtomicU64,
    demo: AtomicBool,
    /// The open list before filtering and sorting.
    all: Mutex<Vec<Song>>,
    here: Mutex<Option<Dest>>,
    history: Mutex<Vec<(Dest, i32)>>,
    /// The last song the change hook ran for.
    heard: Mutex<String>,
    demo_liked: Mutex<std::collections::HashSet<String>>,
    /// The queue was edited: Spotify's copy is replaced when the current song ends.
    stale: AtomicBool,
    /// The song just asked for, so late reports of the old list are ignored.
    awaiting: Mutex<Option<(String, Instant)>>,
    home: Mutex<Vec<home::Shelf>>,
    lyrics: Mutex<lyrics::Lyrics>,
    /// The playlist or album the right-click menu is open for.
    menu_list: Mutex<List>,
    mood: Mutex<aura::Mood>,
}

type Ctx = Arc<Shared>;

/// A place the app can be, kept for the back button.
#[derive(Clone, PartialEq)]
enum Dest {
    Page(String),
    List(List),
}

fn clock(ms: u64) -> SharedString {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60).into()
}

fn on_ui(ui: &Weak<App>, f: impl FnOnce(App) + Send + 'static) {
    let _ = ui.upgrade_in_event_loop(f);
}

fn image_for(ctx: &Ctx, url: &str) -> slint::Image {
    ctx.art.get(url).map(slint::Image::from_rgba8).unwrap_or_default()
}

fn people(artists: &[Artist]) -> ModelRc<Person> {
    let rows: Vec<Person> = artists.iter().map(|a| Person { name: a.name.as_str().into(), id: a.id.as_str().into() }).collect();
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn row(ctx: &Ctx, s: &Song) -> Track {
    Track {
        artists: people(&s.people()),
        title: s.title.as_str().into(),
        artist: s.artist.as_str().into(),
        album: s.album.as_str().into(),
        time: clock(s.ms),
        uri: s.uri.as_str().into(),
        ms: s.ms as i32,
        art_url: s.art_url.as_str().into(),
        art: image_for(ctx, &s.art_url),
        album_id: s.album_id.as_str().into(),
        artist_id: s.artist_id.as_str().into(),
    }
}

fn song_of(t: &Track) -> Song {
    Song {
        title: t.title.to_string(),
        artist: t.artist.to_string(),
        album: t.album.to_string(),
        ms: t.ms.max(0) as u64,
        uri: t.uri.to_string(),
        art_url: t.art_url.to_string(),
        album_id: t.album_id.to_string(),
        artist_id: t.artist_id.to_string(),
        artists: t.artists.iter().map(|a| Artist { name: a.name.to_string(), id: a.id.to_string() }).collect(),
    }
}

fn stat(ctx: &Ctx, name: &str, sub: &str, url: &str) -> Stat {
    Stat { name: name.into(), sub: sub.into(), art_url: url.into(), art: image_for(ctx, url), ..Default::default() }
}

fn song_stat(ctx: &Ctx, s: &Song) -> Stat {
    Stat { id: s.artist_id.as_str().into(), ..stat(ctx, &s.title, &s.artist, &s.art_url) }
}

/// The account's own top lists, as Spotify computes them.
fn load_stats(ui: &App, ctx: &Ctx) {
    let range = ["short_term", "medium_term", "long_term"][ui.get_stat_range().clamp(0, 2) as usize];
    if ctx.demo.load(Ordering::SeqCst) {
        let songs = demo::songs();
        let rows: Vec<Stat> = songs.iter().take(8).map(|s| song_stat(ctx, s)).collect();
        let artists: Vec<Stat> = songs
            .iter()
            .take(8)
            .map(|s| Stat { id: s.artist_id.as_str().into(), ..stat(ctx, &s.people()[0].name, "", &s.art_url) })
            .collect();
        ui.set_top_songs(ModelRc::from(Rc::new(VecModel::from(rows))));
        ui.set_top_artists(ModelRc::from(Rc::new(VecModel::from(artists))));
        ui.set_stat_liked("10".into());
        ui.set_stat_lists("3".into());
        return;
    }
    load(
        ui,
        ctx,
        move |api| {
            Ok((
                api.get(&format!("/me/top/tracks?limit=10&time_range={range}"))?,
                api.get(&format!("/me/top/artists?limit=10&time_range={range}"))?,
                api.get("/me/tracks?limit=1")?["total"].as_u64(),
                api.get("/me/playlists?limit=1")?["total"].as_u64(),
            ))
        },
        |ui, ctx, (tracks, artists, liked, lists)| {
            let songs: Vec<Stat> = api::songs(&tracks["items"]).iter().map(|s| song_stat(ctx, s)).collect();
            let artists: Vec<Stat> = artists["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    let url = a["images"][1]["url"].as_str().or(a["images"][0]["url"].as_str()).unwrap_or_default();
                    let id = a["id"].as_str().unwrap_or_default().into();
                    Stat { id, ..stat(ctx, a["name"].as_str().unwrap_or_default(), "", url) }
                })
                .collect();
            ui.set_top_songs(ModelRc::from(Rc::new(VecModel::from(songs))));
            ui.set_top_artists(ModelRc::from(Rc::new(VecModel::from(artists))));
            let show = |n: Option<u64>| n.map_or("-".to_string(), |n| n.to_string()).into();
            ui.set_stat_liked(show(liked));
            ui.set_stat_lists(show(lists));
        },
    );
}

/// What this app itself has played, counted locally.
fn show_local_stats(ui: &App, ctx: &Ctx) {
    // A Spotify request still in flight must not land on top of these.
    ctx.generation.fetch_add(1, Ordering::SeqCst);
    ui.set_busy(false);
    ui.set_status("".into());
    let s = ctx.stats.lock().unwrap();
    let bars = |map| {
        let top = stats::top(map);
        let most = top.first().map_or(1, |t| t.1) as f32;
        let rows: Vec<Stat> = top
            .into_iter()
            .map(|(name, n)| Stat { name: name.into(), count: n as i32, share: n as f32 / most, ..Default::default() })
            .collect();
        ModelRc::from(Rc::new(VecModel::from(rows)))
    };
    ui.set_stat_minutes((s.ms / 60_000).to_string().into());
    ui.set_stat_plays(s.songs.values().sum::<u64>().to_string().into());
    ui.set_stat_artists(s.artists.len().to_string().into());
    ui.set_top_songs(bars(&s.songs));
    ui.set_top_artists(bars(&s.artists));
}

/// The stats page: Spotify's top lists, or this app's own listening counts.
fn show_stats_page(ui: &App, ctx: &Ctx) {
    if ui.get_stat_source() == 0 {
        load_stats(ui, ctx);
    } else {
        show_local_stats(ui, ctx);
    }
}

fn show_queue(ui: &App, ctx: &Ctx) {
    let next = ctx.queue.lock().unwrap().upcoming().to_vec();
    ui.set_can_reorder(true);
    show_songs(ui, ctx, next);
}

fn show_songs(ui: &App, ctx: &Ctx, songs: Vec<Song>) {
    let rows: Vec<Track> = songs.iter().map(|s| row(ctx, s)).collect();
    *ctx.songs.lock().unwrap() = songs;
    ui.set_tracks(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn show_lists(ui: &App, ctx: &Ctx, lists: Vec<List>) {
    let rows: Vec<Playlist> = lists
        .iter()
        .map(|p| Playlist {
            name: p.name.as_str().into(),
            info: p.info.as_str().into(),
            id: p.id.as_str().into(),
            art_url: p.art_url.as_str().into(),
            art: image_for(ctx, &p.art_url),
        })
        .collect();
    *ctx.lists.lock().unwrap() = lists;
    ui.set_playlists(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn show_shelves(ui: &App, ctx: &Ctx, shelves: Vec<home::Shelf>) {
    let rows: Vec<Shelf> = shelves
        .iter()
        .map(|shelf| {
            let cards: Vec<Card> = shelf
                .items
                .iter()
                .map(|item| {
                    let (title, sub, url) = match item {
                        home::Item::Song(s) => (&s.title, &s.artist, &s.art_url),
                        home::Item::List(l) => (&l.name, &l.info, &l.art_url),
                    };
                    let (uri, ms, artist, credits) = match item {
                        home::Item::Song(s) => (s.uri.as_str(), s.ms, s.artist.as_str(), s.people()),
                        home::Item::List(_) => ("", 0, "", Vec::new()),
                    };
                    let (album, album_id, artist_id) = match item {
                        home::Item::Song(s) => (s.album.as_str(), s.album_id.as_str(), s.artist_id.as_str()),
                        home::Item::List(_) => ("", "", ""),
                    };
                    Card {
                        artists: people(&credits),
                        album: album.into(),
                        album_id: album_id.into(),
                        artist_id: artist_id.into(),
                        uri: uri.into(),
                        ms: ms as i32,
                        artist: artist.into(),
                        title: title.as_str().into(),
                        sub: sub.as_str().into(),
                        art_url: url.as_str().into(),
                        art: image_for(ctx, url),
                    }
                })
                .collect();
            Shelf { title: shelf.title.into(), cards: ModelRc::from(Rc::new(VecModel::from(cards))) }
        })
        .collect();
    *ctx.shelves.lock().unwrap() = shelves;
    ui.set_shelves(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// Puts a freshly downloaded cover into every place that is waiting for it.
fn apply_art(ui: &App, url: &str, image: slint::Image) {
    let tracks = ui.get_tracks();
    for i in 0..tracks.row_count() {
        if let Some(mut t) = tracks.row_data(i).filter(|t| t.art_url == url) {
            t.art = image.clone();
            tracks.set_row_data(i, t);
        }
    }
    let lists = ui.get_playlists();
    for i in 0..lists.row_count() {
        if let Some(mut p) = lists.row_data(i).filter(|p| p.art_url == url) {
            p.art = image.clone();
            lists.set_row_data(i, p);
        }
    }
    for stats in [ui.get_top_songs(), ui.get_top_artists()] {
        for i in 0..stats.row_count() {
            if let Some(mut s) = stats.row_data(i).filter(|s| s.art_url == url) {
                s.art = image.clone();
                stats.set_row_data(i, s);
            }
        }
    }
    for shelf in ui.get_shelves().iter() {
        for i in 0..shelf.cards.row_count() {
            if let Some(mut c) = shelf.cards.row_data(i).filter(|c| c.art_url == url) {
                c.art = image.clone();
                shelf.cards.set_row_data(i, c);
            }
        }
    }
    if ui.get_artist_art_url() == url {
        ui.set_artist_art(image.clone());
    }
    let mut now = ui.get_now();
    if now.art_url != url && art::hq(&now.art_url) == url {
        ui.set_big_art(image.clone());
    }
    if now.art_url == url {
        now.art = image;
        ui.set_now(now);
    }
}

/// Runs a request off the UI thread; results from an older page are dropped.
fn load<T: Send + 'static>(
    ui: &App,
    ctx: &Ctx,
    work: impl FnOnce(&Api) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&App, &Ctx, T) + Send + 'static,
) {
    let generation = ctx.generation.fetch_add(1, Ordering::SeqCst) + 1;
    ui.set_busy(true);
    ui.set_status("".into());
    let (weak, ctx) = (ui.as_weak(), ctx.clone());
    std::thread::spawn(move || {
        let result = work(&ctx.api);
        on_ui(&weak, move |ui| {
            if ctx.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            ui.set_busy(false);
            match result {
                Ok(value) => done(&ui, &ctx, value),
                Err(e) => ui.set_status(e.into()),
            }
        });
    });
}

/// Shows a full list, subject to the filter and sort boxes.
fn set_list(ui: &App, ctx: &Ctx, songs: Vec<Song>) {
    *ctx.all.lock().unwrap() = songs;
    refine(ui, ctx);
}

fn refine(ui: &App, ctx: &Ctx) {
    let songs = browse::refine(&ctx.all.lock().unwrap(), &ui.get_filter(), ui.get_sort());
    show_songs(ui, ctx, songs);
}

fn show_found(ui: &App, ctx: &Ctx, found: Found) {
    match found {
        Found::Songs(songs) => {
            ui.set_view("tracks".into());
            set_list(ui, ctx, songs);
        }
        Found::Lists(lists) => {
            ui.set_view("lists".into());
            show_lists(ui, ctx, lists);
        }
    }
}

/// Moves somewhere new and remembers where we were.
fn go(ui: &App, ctx: &Ctx, dest: Dest) {
    let previous = ctx.here.lock().unwrap().replace(dest.clone());
    if let Some(previous) = previous.filter(|p| *p != dest) {
        let mut history = ctx.history.lock().unwrap();
        history.push((previous, ui.get_tab()));
        if history.len() > 30 {
            history.remove(0);
        }
    }
    ui.set_tab(0);
    render(ui, ctx);
}

fn back(ui: &App, ctx: &Ctx) {
    let Some((dest, tab)) = ctx.history.lock().unwrap().pop() else { return };
    *ctx.here.lock().unwrap() = Some(dest);
    ui.set_tab(tab);
    render(ui, ctx);
}

fn open_page(ui: &App, ctx: &Ctx, page: &str) {
    go(ui, ctx, Dest::Page(page.into()));
}

fn open_list(ui: &App, ctx: &Ctx, list: List) {
    go(ui, ctx, Dest::List(list));
}

fn play_context(ui: &App, ctx: &Ctx, list: List) {
    let device = ctx.play.lock().unwrap().device.clone();
    if device.is_empty() {
        return ui.invoke_toast("The player is still starting. Try again in a moment.".into());
    }
    // Spotify orders these songs, so the app's own queue steps aside.
    *ctx.queue.lock().unwrap() = Default::default();
    ctx.stale.store(false, Ordering::SeqCst);
    ctx.dirty.store(false, Ordering::SeqCst);
    *ctx.awaiting.lock().unwrap() = None;
    ui.invoke_toast(format!("Playing {}", list.name).into());
    let (shuffle, repeat) = (ui.get_shuffle(), ["off", "context", "track"][ui.get_repeat().rem_euclid(3) as usize]);
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || match ctx.api.play_context(&device, &format!("spotify:playlist:{}", list.id)) {
        Ok(()) => {
            let _ = ctx.api.set_mode(&device, shuffle, repeat);
        }
        Err(e) => on_ui(&weak, move |ui| ui.invoke_toast(e.into())),
    });
}

/// Spotify answers this way for playlists whose songs apps may not read.
fn unlistable(error: &str) -> bool {
    error.contains("403") || error.contains("404")
}

fn list_songs(api: &Api, list: &List) -> Result<Vec<Song>, String> {
    if list.kind == Kind::Album {
        return Ok(browse::album(api, &list.id)?.1);
    }
    Ok(api::songs(&Value::Array(api.all(&format!("/playlists/{}/items?", list.id), 2000)?)))
}

fn random_below(n: usize) -> usize {
    let mut bytes = [0u8; 4];
    let _ = getrandom::fill(&mut bytes);
    u32::from_le_bytes(bytes) as usize % n.max(1)
}

/// "play", "shuffle", "next" or "queue" for a playlist or album that is not necessarily on screen.
fn list_action(ui: &App, ctx: &Ctx, list: List, action: String) {
    if ctx.demo.load(Ordering::SeqCst) {
        let songs = demo::songs().into_iter().filter(|s| list.kind != Kind::Album || s.album == list.name).collect();
        return act_on(ui, ctx, list, &action, songs);
    }
    if list.owner == api::MADE_BY_SPOTIFY && (action == "next" || action == "queue") {
        return ui.invoke_toast("Spotify doesn't let apps read this playlist's songs".into());
    }
    if list.owner == api::MADE_BY_SPOTIFY {
        ui.set_shuffle(action == "shuffle");
        return play_context(ui, ctx, list);
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        let found = list_songs(&ctx.api, &list);
        on_ui(&weak, move |ui| match found {
            Ok(songs) => act_on(&ui, &ctx, list, &action, songs),
            Err(e) if unlistable(&e) && (action == "play" || action == "shuffle") => {
                ui.set_shuffle(action == "shuffle");
                play_context(&ui, &ctx, list);
            }
            Err(e) if unlistable(&e) => ui.invoke_toast("Spotify doesn't let apps read this playlist's songs".into()),
            Err(e) => ui.invoke_toast(e.into()),
        });
    });
}

fn act_on(ui: &App, ctx: &Ctx, list: List, action: &str, mut songs: Vec<Song>) {
    if songs.is_empty() {
        return ui.invoke_toast("Nothing to play there".into());
    }
    let now = ui.get_now();
    let (idle, ours) = {
        let q = ctx.queue.lock().unwrap();
        let ours = q.current().is_some_and(|s| s.uri == now.uri.as_str() || (now.title == s.title.as_str() && now.artist == s.artist.as_str()));
        (q.current().is_none(), ours)
    };
    let adding = action == "next" || action == "queue";
    // Something this app did not order is playing: use Spotify's own queue, one song at a time.
    if adding && !ours && !now.uri.is_empty() && !ctx.demo.load(Ordering::SeqCst) && !ctx.dirty.load(Ordering::SeqCst) {
        // shortcut: 30 songs, because each is one request and Spotify rate limits them.
        songs.truncate(30);
        let device = ctx.play.lock().unwrap().device.clone();
        let (ctx, weak) = (ctx.clone(), ui.as_weak());
        std::thread::spawn(move || {
            let count = songs.len();
            let result = songs.iter().try_for_each(|s| ctx.api.add_to_spotify_queue(&device, &s.uri));
            let note = result.err().unwrap_or_else(|| format!("Added {count} songs to Spotify's queue"));
            on_ui(&weak, move |ui| ui.invoke_toast(note.into()));
        });
        return;
    }
    if !adding || idle {
        let shuffled = action == "shuffle";
        let start = if shuffled { random_below(songs.len()) } else { 0 };
        ui.set_shuffle(shuffled);
        save_prefs(ui);
        return play_from(ui, ctx, songs, start);
    }
    let count = songs.len();
    ctx.queue.lock().unwrap().add_all(songs, action == "next");
    queue_edited(ui, ctx);
    ui.invoke_toast(format!("Added {count} songs from {}", list.name).into());
}

/// Draws wherever we are now, from a clean slate.
fn render(ui: &App, ctx: &Ctx) {
    let Some(dest) = ctx.here.lock().unwrap().clone() else { return };
    ctx.generation.fetch_add(1, Ordering::SeqCst);
    ui.set_busy(false);
    ui.set_status("".into());
    ui.set_filter("".into());
    ui.set_sort(0);
    ui.set_can_reorder(false);
    ui.set_in_order(true);
    ui.set_can_save(false);
    ui.set_renaming(false);
    ui.set_can_back(!ctx.history.lock().unwrap().is_empty());
    ui.set_locked(false);
    set_list(ui, ctx, Vec::new());
    show_lists(ui, ctx, Vec::new());
    show_shelves(ui, ctx, Vec::new());
    ui.set_artist_art_url("".into());
    ui.set_artist_art(Default::default());
    ui.set_artist_info("".into());
    match dest {
        Dest::Page(page) => render_page(ui, ctx, &page),
        Dest::List(list) => render_list(ui, ctx, list),
    }
}

fn set_tabs(ui: &App, names: &[&str]) {
    let names: Vec<SharedString> = names.iter().map(|n| (*n).into()).collect();
    ui.set_tabs(ModelRc::from(Rc::new(VecModel::from(names))));
}

fn render_page(ui: &App, ctx: &Ctx, page: &str) {
    ui.set_page(page.into());
    let (title, view) = match page {
        "home" => ("Home", ""),
        "liked" => ("Liked", "tracks"),
        "recent" => ("Recent", "tracks"),
        "playlists" => ("Library", "lists"),
        "search" => ("Search", "tracks"),
        "queue" => ("Queue", "tracks"),
        "stats" => ("Your stats", ""),
        _ => ("About", ""),
    };
    ui.set_headline(title.into());
    ui.set_view(view.into());
    set_tabs(
        ui,
        match page {
            "search" => &["Songs", "Artists", "Albums", "Playlists"],
            "playlists" => &["Playlists", "Albums", "Artists"],
            _ => &[],
        },
    );
    let tab = ui.get_tab();
    if page == "stats" {
        return show_stats_page(ui, ctx);
    }
    if page == "search" {
        return run_search(ui, ctx);
    }
    // Fall through to Spotify's own queue only when this app did not start the music.
    if page == "queue" && ctx.queue.lock().unwrap().current().is_some() {
        return show_queue(ui, ctx);
    }
    if ctx.demo.load(Ordering::SeqCst) {
        match page {
            "playlists" => show_lists(ui, ctx, demo_lists(tab)),
            "about" => {}
            "home" => show_shelves(ui, ctx, home::demo()),
            "liked" => {
                let liked = ctx.demo_liked.lock().unwrap().clone();
                set_list(ui, ctx, demo::songs().into_iter().filter(|s| liked.contains(&s.uri)).collect());
            }
            _ => set_list(ui, ctx, demo::songs()),
        }
        return;
    }
    match page {
        // The last shelves stay on screen while fresh ones load.
        "home" => {
            let last = ctx.home.lock().unwrap().clone();
            show_shelves(ui, ctx, last);
            load(ui, ctx, home::fetch, |ui, ctx, (shelves, note)| {
                *ctx.home.lock().unwrap() = shelves.clone();
                show_shelves(ui, ctx, shelves);
                ui.set_status(note.unwrap_or_default().into());
            })
        }
        "liked" => load(
            ui,
            ctx,
            // shortcut: stops at 2000 liked songs; page on scroll if that is not enough.
            |api| Ok(api::songs(&Value::Array(api.all("/me/tracks?", 2000)?))),
            set_list,
        ),
        "recent" => load(
            ui,
            ctx,
            |api| Ok(api::songs(&api.get("/me/player/recently-played?limit=50")?["items"])),
            set_list,
        ),
        "queue" => load(
            ui,
            ctx,
            |api| Ok(api::songs(&api.get("/me/player/queue")?["queue"])),
            |ui, ctx, songs| show_songs(ui, ctx, songs),
        ),
        "playlists" => load(ui, ctx, move |api| browse::library(api, tab), show_lists),
        _ => {}
    }
}

fn demo_lists(tab: i32) -> Vec<List> {
    if tab == 0 {
        return demo::lists();
    }
    let kind = if tab == 1 { Kind::Album } else { Kind::Artist };
    let mut seen = std::collections::HashSet::new();
    demo::songs()
        .into_iter()
        .filter_map(|s| {
            let (id, name, info) = if tab == 1 { (s.album_id, s.album, s.artist) } else { (s.artist_id, s.artist, "Artist".into()) };
            seen.insert(id.clone()).then(|| List { kind, id, name, info, art_url: s.art_url, ..Default::default() })
        })
        .collect()
}

fn run_search(ui: &App, ctx: &Ctx) {
    let (needle, tab) = (ui.get_query().trim().to_lowercase(), ui.get_tab());
    ui.set_view(if tab == 0 { "tracks" } else { "lists" }.into());
    if needle.is_empty() {
        return;
    }
    if ctx.demo.load(Ordering::SeqCst) {
        let found = match tab {
            0 => Found::Songs(browse::refine(&demo::songs(), &needle, 0)),
            // Search tabs are artists, albums, playlists; the demo's are the other way round.
            _ => Found::Lists(
                demo_lists(3 - tab).into_iter().filter(|l| l.name.to_lowercase().contains(&needle)).collect(),
            ),
        };
        return show_found(ui, ctx, found);
    }
    load(ui, ctx, move |api| browse::search(api, &needle, tab), show_found);
}

fn render_list(ui: &App, ctx: &Ctx, list: List) {
    *ctx.open.lock().unwrap() = list.clone();
    ui.set_page(list.kind.name().into());
    ui.set_headline(list.name.as_str().into());
    ui.set_view(if list.kind == Kind::Artist { "artist" } else { "tracks" }.into());
    set_tabs(ui, &[]);
    if list.kind == Kind::Artist {
        return render_artist(ui, ctx, list);
    }
    ui.set_artist_art_url(list.art_url.as_str().into());
    ui.set_artist_art(image_for(ctx, &list.art_url));
    if ctx.demo.load(Ordering::SeqCst) {
        set_list(ui, ctx, demo::songs().into_iter().filter(|s| s.album == list.name).collect());
    } else if list.kind == Kind::Album {
        load(
            ui,
            ctx,
            move |api| browse::album(api, &list.id),
            |ui, ctx, (full, songs)| {
                ui.set_headline(full.name.as_str().into());
                set_list(ui, ctx, songs);
            },
        );
    } else if list.owner == api::MADE_BY_SPOTIFY {
        ui.set_locked(true);
    } else {
        load(
            ui,
            ctx,
            move |api| {
                let me = api.get("/me")?["id"].as_str().unwrap_or_default().to_string();
                let items = match api.all(&format!("/playlists/{}/items?", list.id), 2000) {
                    Ok(items) => items,
                    Err(e) if unlistable(&e) => return Ok(None),
                    Err(e) => return Err(e),
                };
                let total = items.len();
                Ok(Some((me, total, api::songs(&Value::Array(items)))))
            },
            |ui, ctx, found| {
                let Some((me, total, songs)) = found else { return ui.set_locked(true) };
                let open = ctx.open.lock().unwrap().clone();
                ui.set_can_reorder(open.owner == me || open.collaborative);
                // Skipped items (podcasts, local files) would shift row numbers.
                ui.set_in_order(songs.len() == total);
                *ctx.me.lock().unwrap() = me;
                set_list(ui, ctx, songs);
            },
        );
    }
    check_saved(ui, ctx);
}

/// An artist's page is fetched each time it is opened; nothing about them is stored.
fn render_artist(ui: &App, ctx: &Ctx, list: List) {
    if ctx.demo.load(Ordering::SeqCst) {
        let songs: Vec<Song> = demo::songs().into_iter().filter(|s| s.people().iter().any(|a| a.name == list.name)).collect();
        let albums: Vec<List> = demo_lists(1).into_iter().filter(|l| l.info == list.name).collect();
        let art = songs.first().map(|s| s.art_url.clone()).unwrap_or_default();
        let profile = browse::Profile {
            artist: List { art_url: art, ..list },
            genres: vec!["indie pop".into()],
            songs,
            releases: [albums, Vec::new(), Vec::new()],
        };
        return show_artist(ui, ctx, profile);
    }
    load(ui, ctx, move |api| browse::artist(api, &list), show_artist);
}

fn show_artist(ui: &App, ctx: &Ctx, profile: browse::Profile) {
    ui.set_headline(profile.artist.name.as_str().into());
    ui.set_artist_info(profile.genres.join("  ·  ").into());
    ui.set_artist_art_url(profile.artist.art_url.as_str().into());
    ui.set_artist_art(image_for(ctx, &profile.artist.art_url));
    *ctx.open.lock().unwrap() = profile.artist;
    set_list(ui, ctx, profile.songs);
    let shelves = browse::RELEASES
        .iter()
        .zip(profile.releases)
        .filter(|(_, lists)| !lists.is_empty())
        .map(|((title, _), lists)| home::Shelf { title, items: lists.into_iter().map(home::Item::List).collect() })
        .collect();
    show_shelves(ui, ctx, shelves);
    check_saved(ui, ctx);
}

/// Fills in the Save / Follow button for an album or artist.
fn check_saved(ui: &App, ctx: &Ctx) {
    let open = ctx.open.lock().unwrap().clone();
    if !browse::can_save(&open) {
        return;
    }
    let uri = format!("spotify:{}:{}", open.kind.name(), open.id);
    ui.set_can_save(true);
    ui.set_saved(false);
    if ctx.demo.load(Ordering::SeqCst) {
        return ui.set_saved(ctx.demo_liked.lock().unwrap().contains(&uri));
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        if let Ok(saved) = ctx.api.saved_in_library(&uri) {
            on_ui(&weak, move |ui| {
                if ctx.open.lock().unwrap().id == open.id {
                    ui.set_saved(saved);
                }
            });
        }
    });
}

/// Adds or removes a URI from the library, then runs `done` with the new state.
fn set_saved(ui: &App, ctx: &Ctx, uri: String, save: bool, done: impl FnOnce(&App) + Send + 'static) {
    if ctx.demo.load(Ordering::SeqCst) {
        let mut liked = ctx.demo_liked.lock().unwrap();
        if save {
            liked.insert(uri);
        } else {
            liked.remove(&uri);
        }
        drop(liked);
        return done(ui);
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        let result = ctx.api.set_in_library(&uri, save);
        on_ui(&weak, move |ui| match result {
            Ok(()) => done(&ui),
            Err(e) => ui.invoke_toast(e.into()),
        });
    });
}

/// Asks whether a song is liked and hands the answer to `done`.
fn check_liked(ui: &App, ctx: &Ctx, uri: String, done: impl FnOnce(&App, &str, bool) + Send + 'static) {
    if ctx.demo.load(Ordering::SeqCst) {
        let liked = ctx.demo_liked.lock().unwrap().contains(&uri);
        return done(ui, &uri, liked);
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        if let Ok(liked) = ctx.api.saved_in_library(&uri) {
            on_ui(&weak, move |ui| done(&ui, &uri, liked));
        }
    });
}

fn toggle_like(ui: &App, ctx: &Ctx, uri: String) {
    if uri.is_empty() {
        return;
    }
    if uri.starts_with("spotify:") && !uri.starts_with("spotify:track:") {
        return ui.invoke_toast("Only Spotify songs can be liked".into());
    }
    // The heart on screen decides, and changes at once; a refusal puts it back.
    let menu = ui.global::<Menu>();
    let now = ui.get_now().uri == uri.as_str();
    let save = !if now { ui.get_liked() } else { menu.get_liked() };
    let show = |ui: &App, uri: &str, liked: bool| {
        if ui.get_now().uri == uri {
            ui.set_liked(liked);
        }
        if ui.global::<Menu>().get_track().uri == uri {
            ui.global::<Menu>().set_liked(liked);
        }
    };
    show(ui, &uri, save);
    let note = if save { "Added to Liked" } else { "Removed from Liked" };
    if ctx.demo.load(Ordering::SeqCst) {
        set_saved(ui, ctx, uri, save, move |ui| ui.invoke_toast(note.into()));
        return;
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        let result = ctx.api.set_in_library(&uri, save);
        on_ui(&weak, move |ui| match result {
            Ok(()) => ui.invoke_toast(note.into()),
            Err(e) => {
                show(&ui, &uri, !save);
                ui.invoke_toast(e.into());
            }
        });
    });
}

fn save_session(ctx: &Ctx) {
    if ctx.demo.load(Ordering::SeqCst) {
        return;
    }
    let at_ms = position(&ctx.play.lock().unwrap());
    let q = ctx.queue.lock().unwrap();
    let (songs, at) = q.snapshot();
    if !songs.is_empty() {
        store::save_session(songs, at, at_ms);
    }
}

/// Puts the last queue back, paused. The first press of play sends it to Spotify.
fn restore_session(ui: &App, ctx: &Ctx) {
    let Some((songs, at, ms)) = store::load_session() else { return };
    let song = songs[at].clone();
    ctx.queue.lock().unwrap().start(songs, at, false);
    {
        let mut p = ctx.play.lock().unwrap();
        (p.position, p.duration, p.since, p.paused) = (ms, song.ms, Instant::now(), true);
    }
    *ctx.heard.lock().unwrap() = song.uri.clone();
    ui.set_now(row(ctx, &song));
    ctx.art.get(&song.art_url);
    fetch_mood(ctx, &song);
    ctx.dirty.store(true, Ordering::SeqCst);
    check_liked(ui, ctx, song.uri, |ui, uri, liked| {
        if ui.get_now().uri == uri {
            ui.set_liked(liked);
        }
    });
}

/// The artist's genres set how the glow moves.
fn fetch_mood(ctx: &Ctx, song: &Song) {
    *ctx.mood.lock().unwrap() = Default::default();
    if ctx.demo.load(Ordering::SeqCst) || song.artist_id.is_empty() {
        return;
    }
    let (ctx, id, uri) = (ctx.clone(), song.artist_id.clone(), song.uri.clone());
    std::thread::spawn(move || {
        let Ok(info) = ctx.api.get(&format!("/artists/{id}")) else { return };
        // A slow answer must not land on the next song.
        if *ctx.heard.lock().unwrap() == uri {
            *ctx.mood.lock().unwrap() = aura::mood(&browse::genres(&info));
        }
    });
}

/// Everything that should happen once per new song.
fn song_changed(ui: &App, ctx: &Ctx) {
    let now = song_of(&ui.get_now());
    if std::mem::replace(&mut *ctx.heard.lock().unwrap(), now.uri.clone()) == now.uri {
        return;
    }
    ui.set_liked(false);
    fetch_mood(ctx, &now);
    check_liked(ui, ctx, now.uri.clone(), |ui, uri, liked| {
        if ui.get_now().uri == uri {
            ui.set_liked(liked);
        }
    });
    save_session(ctx);
    let (ours, last, refill) = {
        let q = ctx.queue.lock().unwrap();
        let ours = q.current().is_some_and(|s| s.uri == now.uri || (s.title == now.title && s.artist == now.artist));
        (ours, q.upcoming().is_empty(), ours && q.needs_refill())
    };
    if refill && !ctx.demo.load(Ordering::SeqCst) {
        return queue_edited(ui, ctx);
    }
    if !(ours && last && ui.get_autoplay() && ui.get_repeat() == 0) || ctx.demo.load(Ordering::SeqCst) {
        return;
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        let found = browse::radio(&ctx.api, &now);
        on_ui(&weak, move |ui| {
            // Skipped on, or queued something, while this was loading.
            if ui.get_now().uri != now.uri.as_str() || !ctx.queue.lock().unwrap().upcoming().is_empty() {
                return;
            }
            if let Ok(songs) = found {
                if ctx.queue.lock().unwrap().extend(songs) > 0 {
                    queue_edited(&ui, &ctx);
                    ui.invoke_toast("Keeping the music going".into());
                }
            }
        });
    });
}

fn enter(ui: &App, ctx: &Ctx) {
    ui.set_signed_in(true);
    open_page(ui, ctx, "home");
}

fn start_audio(ui: Weak<App>, ctx: Ctx) {
    if ctx.audio.lock().unwrap().is_some() {
        return run(&ctx, "location.reload()".into());
    }
    let weak = ui.clone();
    let shared = Arc::downgrade(&ctx);
    let audio = audio::Audio::start(Box::new(move |text| {
        let (Some(ctx), Ok(msg)) = (shared.upgrade(), serde_json::from_str::<Value>(&text)) else {
            return;
        };
        on_message(&weak, &ctx, msg);
    }));
    *ctx.audio.lock().unwrap() = Some(audio);
}

fn on_message(ui: &Weak<App>, ctx: &Ctx, msg: Value) {
    let text = |key: &str| msg[key].as_str().unwrap_or_default().to_string();
    // The CI startup test reads this to confirm the hidden page is alive.
    if std::env::var_os("RUSTY_MUSIC_FAKE_SESSION").is_some() {
        eprintln!("audio message: {msg}");
    }
    match msg["type"].as_str() {
        Some("token") => {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                match ctx.api.token() {
                    Ok(token) => run(&ctx, format!("giveToken({})", Value::String(token))),
                    Err(e) => eprintln!("token refresh failed: {e}"),
                }
            });
        }
        Some("ready") => {
            ctx.play.lock().unwrap().device = text("device");
            // A new player starts at its own volume; put the slider's back.
            let ctx = ctx.clone();
            on_ui(ui, move |ui| run(&ctx, format!("control('volume', {})", ui.get_volume())));
        }
        Some("error") => {
            let message = text("message");
            on_ui(ui, move |ui| ui.set_status(message.into()));
        }
        Some("state") => {
            let song = Song {
                artists: msg["artists"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| Artist { name: a[0].as_str().unwrap_or_default().into(), id: a[1].as_str().unwrap_or_default().into() })
                    .collect(),
                title: text("title"),
                artist: text("artist"),
                album: text("album"),
                ms: msg["duration"].as_u64().unwrap_or(0),
                uri: text("uri"),
                art_url: art::thumb(&text("art")),
                album_id: text("albumId"),
                artist_id: text("artistId"),
            };
            let paused = msg["paused"].as_bool().unwrap_or(true);
            let repeat = msg["repeat"].as_i64();
            {
                let mut p = ctx.play.lock().unwrap();
                p.position = msg["position"].as_u64().unwrap_or(0);
                p.duration = song.ms;
                p.since = Instant::now();
                p.paused = paused;
            }
            let ctx = ctx.clone();
            on_ui(ui, move |ui| {
                let before = ui.get_now().uri;
                if outdated(&ui, &ctx, &before, &song) {
                    return;
                }
                ctx.queue.lock().unwrap().follow(&song);
                if ui.get_page() == "queue" && before != song.uri.as_str() && ctx.queue.lock().unwrap().current().is_some() {
                    show_queue(&ui, &ctx);
                }
                ui.set_now(row(&ctx, &song));
                ui.set_playing(!paused);
                // Follow a repeat change made from another Spotify app.
                if let Some(repeat) = repeat {
                    ui.set_repeat(repeat as i32);
                }
                song_changed(&ui, &ctx);
            });
        }
        _ => {}
    }
}

/// Catches Spotify playing on from the list it had before an edit.
fn outdated(ui: &App, ctx: &Ctx, before: &str, song: &Song) -> bool {
    {
        let mut awaiting = ctx.awaiting.lock().unwrap();
        if let Some((uri, since)) = awaiting.as_ref() {
            if *uri != song.uri && since.elapsed().as_secs() < 3 && ctx.queue.lock().unwrap().handed(&song.uri) {
                return true;
            }
            *awaiting = None;
        }
    }
    if !ctx.stale.load(Ordering::SeqCst) || before == song.uri {
        return false;
    }
    let moved_on = {
        let q = ctx.queue.lock().unwrap();
        let (order, at) = q.snapshot();
        q.current().is_some_and(|s| s.uri == before)
            && q.handed(&song.uri)
            && q.upcoming().first().is_none_or(|s| s.uri != song.uri)
            && at.checked_sub(1).is_none_or(|i| order[i].uri != song.uri)
    };
    if moved_on && !step_own(ui, ctx, 1) {
        ctx.stale.store(false, Ordering::SeqCst);
        run(ctx, "control('pause')".into());
    }
    moved_on
}

fn run(ctx: &Ctx, script: String) {
    if let Some(audio) = ctx.audio.lock().unwrap().as_ref() {
        audio.run(script);
    }
}

/// Splits a line into rows of about `cols` characters, keeping the syllables of a word together.
fn wrap(words: &[lyrics::Word], cols: usize) -> Vec<Vec<LyricWord>> {
    let mut rows: Vec<Vec<LyricWord>> = vec![Vec::new()];
    let mut used = 0;
    let mut i = 0;
    while i < words.len() {
        let mut end = i + 1;
        while end < words.len() && !words[end - 1].space {
            end += 1;
        }
        let len: usize = words[i..end].iter().map(|w| w.text.chars().count()).sum::<usize>() + 1;
        for w in &words[i..end] {
            let own = w.text.chars().count() + w.space as usize;
            // A word longer than a whole row (text without spaces) may break anywhere.
            let needs = if len > cols { own } else if std::ptr::eq(w, &words[i]) { len } else { 0 };
            if used > 0 && needs > 0 && used + needs > cols + 1 {
                rows.push(Vec::new());
                used = 0;
            }
            used += own;
            let word = LyricWord { text: w.text.as_str().into(), start: w.start as i32, space: w.space };
            rows.last_mut().unwrap().push(word);
        }
        i = end;
    }
    rows
}

fn plain_line(words: &[lyrics::Word]) -> String {
    words.iter().map(|w| format!("{}{}", w.text, if w.space { " " } else { "" })).collect::<String>().trim().into()
}

/// Rebuilds the lyric rows for the space there is now.
fn lay_lyrics(ui: &App, ctx: &Ctx) {
    let cols = ui.get_lyric_cols().max(8) as usize;
    let mut row = 0;
    let rows: Vec<LyricLine> = ctx
        .lyrics
        .lock()
        .unwrap()
        .lines
        .iter()
        .map(|l| {
            let wrapped: Vec<LyricRow> = wrap(&l.words, cols)
                .into_iter()
                .map(|words| LyricRow { words: ModelRc::from(Rc::new(VecModel::from(words))) })
                .collect();
            let first = row;
            row += wrapped.len() as i32;
            LyricLine { start: l.start as i32, row: first, rows: ModelRc::from(Rc::new(VecModel::from(wrapped))) }
        })
        .collect();
    ui.set_lyric_line(-1);
    ui.set_lyric_row(0);
    ui.set_lyrics(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn show_lyrics(ui: &App, ctx: &Ctx, found: lyrics::Lyrics, hint: &str) {
    ui.set_lyrics_hint(hint.into());
    ui.set_lyrics_plain(found.plain.as_str().into());
    *ctx.lyrics.lock().unwrap() = found;
    lay_lyrics(ui, ctx);
}

fn load_lyrics(ui: &App, ctx: &Ctx) {
    let now = ui.get_now();
    if ctx.demo.load(Ordering::SeqCst) {
        return show_lyrics(ui, ctx, lyrics::Lyrics { lines: lyrics::parse(demo::LYRICS), plain: String::new() }, "");
    }
    if now.uri.is_empty() {
        return show_lyrics(ui, ctx, Default::default(), "Play a song to see its lyrics.");
    }
    show_lyrics(ui, ctx, Default::default(), "Finding lyrics…");
    let (weak, ctx) = (ui.as_weak(), ctx.clone());
    std::thread::spawn(move || {
        let result = lyrics::load(&now.uri, &now.artist, &now.title, now.ms.max(0) as u64);
        on_ui(&weak, move |ui| {
            // The song may have changed while this was downloading.
            if ui.get_now().uri != now.uri {
                return;
            }
            match result {
                Ok(found) if found == Default::default() => show_lyrics(&ui, &ctx, found, "No lyrics found for this song."),
                Ok(found) => show_lyrics(&ui, &ctx, found, ""),
                Err(_) => show_lyrics(&ui, &ctx, Default::default(), "Couldn't reach the lyrics service. Close and reopen to retry."),
            }
        });
    });
}

/// Remembers the player choices, and hands shuffle and repeat on.
fn save_prefs(ui: &App) {
    store::save_prefs(serde_json::json!({
        "volume": ui.get_volume(), "shuffle": ui.get_shuffle(), "repeat": ui.get_repeat(), "aura": ui.get_aura(),
        "autoplay": ui.get_autoplay()
    }));
}

fn play_index(ui: &App, ctx: &Ctx, index: usize) {
    let songs = ctx.songs.lock().unwrap().clone();
    play_from(ui, ctx, songs, index);
}

fn play_from(ui: &App, ctx: &Ctx, songs: Vec<Song>, index: usize) {
    if index >= songs.len() {
        return;
    }
    ctx.queue.lock().unwrap().start(songs, index, ui.get_shuffle());
    send_queue(ui, ctx, 0);
}

/// Gives Spotify the queue, starting its current song at `position_ms`.
fn send_queue(ui: &App, ctx: &Ctx, position_ms: u64) {
    let (song, (uris, offset)) = {
        let mut q = ctx.queue.lock().unwrap();
        let Some(song) = q.current().cloned() else { return };
        (song, q.window())
    };
    ctx.dirty.store(false, Ordering::SeqCst);
    ctx.stale.store(false, Ordering::SeqCst);
    if ctx.demo.load(Ordering::SeqCst) {
        let mut p = ctx.play.lock().unwrap();
        (p.position, p.duration, p.since, p.paused) = (position_ms, song.ms, Instant::now(), false);
        ui.set_now(row(ctx, &song));
        ui.set_playing(true);
        song_changed(ui, ctx);
        return;
    }
    let device = ctx.play.lock().unwrap().device.clone();
    if device.is_empty() {
        ui.set_status("The player is still starting. Try again in a moment.".into());
        return;
    }
    let repeat = ["off", "context", "track"][ui.get_repeat().rem_euclid(3) as usize];
    *ctx.awaiting.lock().unwrap() = Some((song.uri.clone(), Instant::now()));
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        if let Err(e) = ctx.api.play(&device, &uris, offset, position_ms) {
            on_ui(&weak, move |ui| ui.invoke_toast(e.into()));
        } else {
            // Modes can only be set once this device is active. Shuffling is done here.
            let _ = ctx.api.set_mode(&device, false, repeat);
        }
    });
}

/// After an edit. Sending the list again would restart the song and stutter, so that waits
/// until the song ends or is skipped.
fn queue_edited(ui: &App, ctx: &Ctx) {
    // `dirty` means Spotify has no list yet; the first press of play sends the edited one.
    if !ctx.demo.load(Ordering::SeqCst) && !ctx.dirty.load(Ordering::SeqCst) {
        ctx.stale.store(true, Ordering::SeqCst);
    }
    if ui.get_page() == "queue" {
        show_queue(ui, ctx);
    }
}

fn position(p: &Playback) -> u64 {
    let moved = if p.paused { 0 } else { p.since.elapsed().as_millis() as u64 };
    (p.position + moved).min(p.duration)
}

/// Moves along the app's own queue and plays from there. False at either end.
fn step_own(ui: &App, ctx: &Ctx, by: isize) -> bool {
    let song = ctx.queue.lock().unwrap().step(by, ui.get_repeat() == 1);
    if song.is_some() {
        send_queue(ui, ctx, 0);
        if ui.get_page() == "queue" {
            show_queue(ui, ctx);
        }
    }
    song.is_some()
}

/// Changes a playlist in the background, then reloads it.
fn edit_list(ui: &App, ctx: &Ctx, method: &'static str, path: String, body: Value, done: &'static str) {
    if ctx.demo.load(Ordering::SeqCst) {
        return ui.invoke_toast("Playlists can't be changed in the demo".into());
    }
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        let result = ctx.api.send(method, &path, body);
        on_ui(&weak, move |ui| {
            if let Err(e) = &result {
                ui.invoke_toast(e.into());
            } else {
                ui.invoke_toast(done.into());
            }
            let open = ctx.open.lock().unwrap().clone();
            if ui.get_page() == "playlist" && path.contains(&open.id) {
                render(&ui, &ctx);
            }
        });
    });
}

/// A windowed exe has no console, so failures are written to a file the user can send.
fn log_path() -> std::path::PathBuf {
    store::data_dir().join("crash.log")
}

fn log_panics() {
    std::panic::set_hook(Box::new(|info| {
        let text = format!("{info}\n{}\n", std::backtrace::Backtrace::force_capture());
        eprintln!("{text}");
        let path = log_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, text);
    }));
}

fn saved_session() -> Option<(String, String)> {
    // CI uses a fake session to exercise the signed-in startup path.
    if std::env::var_os("RUSTY_MUSIC_FAKE_SESSION").is_some() {
        return Some(("fake-client".into(), "fake-refresh".into()));
    }
    store::load()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    log_panics();
    if std::env::args().any(|a| a == "--audio") {
        return audio::child();
    }
    let ui = App::new()?;
    let (tx, rx) = channel();
    let server = api::serve(tx);
    let server_ok = server.is_ok();

    let art_ui = ui.as_weak();
    let art = art::Art::new(move |url, pixels| {
        on_ui(&art_ui, move |ui| apply_art(&ui, &url, slint::Image::from_rgba8(pixels)));
    });
    let ctx: Ctx = Arc::new(Shared {
        api: Api::default(),
        callback: Mutex::new(rx),
        play: Mutex::new(Playback {
            position: 0,
            duration: 0,
            since: Instant::now(),
            paused: true,
            device: String::new(),
        }),
        songs: Default::default(),
        lists: Default::default(),
        shelves: Default::default(),
        queue: Default::default(),
        dirty: Default::default(),
        open: Default::default(),
        me: Default::default(),
        stats: Mutex::new(stats::Stats::load()),
        art,
        audio: Default::default(),
        generation: Default::default(),
        demo: Default::default(),
        all: Default::default(),
        here: Default::default(),
        history: Default::default(),
        heard: Default::default(),
        demo_liked: Default::default(),
        stale: Default::default(),
        awaiting: Default::default(),
        home: Default::default(),
        lyrics: Default::default(),
        menu_list: Default::default(),
        mood: Default::default(),
    });

    if let Err(e) = &server {
        ui.set_status(format!("Port 8888 is busy ({e}). Close the other app and restart.").into());
    }

    macro_rules! on {
        ($setter:ident, |$ui:ident, $ctx:ident $(, $arg:ident)*| $body:block) => {{
            let (weak, $ctx) = (ui.as_weak(), ctx.clone());
            ui.$setter(move |$($arg),*| {
                let Some($ui) = weak.upgrade() else { return };
                $body
            });
        }};
    }

    on!(on_login, |ui, ctx, id| {
        let id = id.trim().to_string();
        if !server_ok {
            ui.set_status("Port 8888 is busy. Close the other app and restart.".into());
            return;
        }
        if id.is_empty() {
            ui.set_status("Paste your Client ID first.".into());
            return;
        }
        ui.set_status("Waiting for you to approve in the browser…".into());
        let (ctx, weak) = (ctx.clone(), ui.as_weak());
        std::thread::spawn(move || {
            // try_lock: a second click while waiting does nothing.
            let Ok(callback) = ctx.callback.try_lock() else { return };
            match ctx.api.login(&id, &callback) {
                Ok(()) => {
                    let (id, refresh) = ctx.api.saved();
                    store::save(&id, &refresh);
                    let ctx = ctx.clone();
                    ctx.demo.store(false, Ordering::SeqCst);
                    *ctx.stats.lock().unwrap() = stats::Stats::load();
                    on_ui(&weak, move |ui| {
                        start_audio(ui.as_weak(), ctx.clone());
                        enter(&ui, &ctx);
                    });
                }
                Err(e) => on_ui(&weak, move |ui| ui.set_status(e.into())),
            }
        });
    });
    on!(on_demo, |ui, ctx| {
        ctx.demo.store(true, Ordering::SeqCst);
        // The demo plays are not saved, so start its stats from nothing.
        *ctx.stats.lock().unwrap() = Default::default();
        enter(&ui, &ctx);
        play_from(&ui, &ctx, demo::songs(), 0);
    });
    on!(on_logout, |ui, ctx| {
        if !ctx.demo.swap(false, Ordering::SeqCst) {
            run(&ctx, "player && player.disconnect()".into());
            store::forget();
            store::forget_session();
            ctx.api.clear();
        }
        ctx.generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut p = ctx.play.lock().unwrap();
            (p.duration, p.paused, p.device) = (0, true, String::new());
        }
        ui.set_now(Track::default());
        ui.set_playing(false);
        ui.set_progress(0.0);
        ui.set_elapsed(clock(0));
        *ctx.queue.lock().unwrap() = Default::default();
        *ctx.here.lock().unwrap() = None;
        ctx.history.lock().unwrap().clear();
        ctx.heard.lock().unwrap().clear();
        ctx.demo_liked.lock().unwrap().clear();
        ui.set_liked(false);
        ctx.stale.store(false, Ordering::SeqCst);
        ctx.home.lock().unwrap().clear();
        set_list(&ui, &ctx, Vec::new());
        show_lists(&ui, &ctx, Vec::new());
        show_shelves(&ui, &ctx, Vec::new());
        ui.set_status("".into());
        ui.set_signed_in(false);
    });
    on!(on_open_page, |ui, ctx, page| {
        open_page(&ui, &ctx, &page);
    });
    on!(on_open_playlist, |ui, ctx, index| {
        let list = ctx.lists.lock().unwrap().get(index as usize).cloned();
        if let Some(list) = list {
            open_list(&ui, &ctx, list);
        }
    });
    on!(on_open_card, |ui, ctx, shelf, index| {
        let Some(shelf) = ctx.shelves.lock().unwrap().get(shelf as usize).cloned() else { return };
        match shelf.items.get(index as usize) {
            Some(home::Item::List(list)) => open_list(&ui, &ctx, list.clone()),
            Some(home::Item::Song(picked)) => {
                let songs: Vec<Song> = shelf
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        home::Item::Song(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect();
                let at = songs.iter().position(|s| s.uri == picked.uri).unwrap_or(0);
                play_from(&ui, &ctx, songs, at);
            }
            None => {}
        }
    });
    on!(on_need_card_art, |ui, ctx, shelf, index| {
        let card = ui.get_shelves().row_data(shelf as usize).and_then(|s| s.cards.row_data(index as usize));
        if let Some(card) = card {
            ctx.art.get(&card.art_url);
        }
    });

    let debounce = Rc::new(Timer::default());
    on!(on_search, |ui, ctx, query| {
        ui.set_query(query);
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        debounce.start(TimerMode::SingleShot, std::time::Duration::from_millis(280), move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_page() == "search" {
                run_search(&ui, &ctx);
            }
        });
    });

    on!(on_back, |ui, ctx| {
        back(&ui, &ctx);
    });
    on!(on_tab_changed, |ui, ctx| {
        render(&ui, &ctx);
    });
    on!(on_refine, |ui, ctx| {
        refine(&ui, &ctx);
    });
    on!(on_play_all, |ui, ctx, shuffled| {
        let songs = ctx.songs.lock().unwrap().clone();
        if ui.get_locked() {
            ui.set_shuffle(shuffled);
            save_prefs(&ui);
            let open = ctx.open.lock().unwrap().clone();
            return play_context(&ui, &ctx, open);
        }
        if songs.is_empty() {
            return;
        }
        let start = if shuffled { random_below(songs.len()) } else { 0 };
        ui.set_shuffle(shuffled);
        save_prefs(&ui);
        play_from(&ui, &ctx, songs, start);
    });
    on!(on_toggle_saved, |ui, ctx| {
        let open = ctx.open.lock().unwrap().clone();
        let save = !ui.get_saved();
        let uri = format!("spotify:{}:{}", open.kind.name(), open.id);
        let ctx2 = ctx.clone();
        set_saved(&ui, &ctx, uri, save, move |ui| {
            if ctx2.open.lock().unwrap().id == open.id {
                ui.set_saved(save);
            }
        });
    });
    on!(on_toggle_like, |ui, ctx, uri| {
        toggle_like(&ui, &ctx, uri.to_string());
    });
    {
        let (weak, shared) = (ui.as_weak(), ctx.clone());
        ui.global::<Nav>().on_artist(move |id, name| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_expanded(false);
            let list = List { kind: Kind::Artist, id: id.to_string(), name: name.to_string(), ..Default::default() };
            open_list(&ui, &shared, list);
        });
        let (weak, shared) = (ui.as_weak(), ctx.clone());
        ui.global::<Nav>().on_album(move |id, name| {
            let Some(ui) = weak.upgrade() else { return };
            if id.is_empty() {
                return;
            }
            ui.set_expanded(false);
            let list = List { kind: Kind::Album, id: id.to_string(), name: name.to_string(), ..Default::default() };
            open_list(&ui, &shared, list);
        });
        let weak = ui.as_weak();
        ui.global::<Nav>().on_queue(move |track| {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_queue_track(track, false);
            }
        });
    }

    // Sleep timer: off, 15, 30, 60 minutes, end of this song.
    let sleep = Rc::new(Timer::default());
    let sleep_step = Rc::new(std::cell::Cell::new(0));
    // The song to stop after, when the last option is chosen.
    let stop_after = Rc::new(std::cell::RefCell::new(String::new()));
    let pause = {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        Rc::new(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ctx.demo.load(Ordering::SeqCst) {
                let mut p = ctx.play.lock().unwrap();
                p.position = position(&p);
                p.paused = true;
                ui.set_playing(false);
            } else {
                run(&ctx, "control('pause')".into());
            }
        })
    };
    {
        let (sleep_step, stop_after) = (sleep_step.clone(), stop_after.clone());
        on!(on_cycle_sleep, |ui, ctx| {
            let step = (sleep_step.get() + 1) % 5;
            sleep_step.set(step);
            sleep.stop();
            stop_after.borrow_mut().clear();
            let note = match step {
                1..=3 => {
                    let minutes = [15, 30, 60][step - 1];
                    let (pause, sleep_step) = (pause.clone(), sleep_step.clone());
                    sleep.start(TimerMode::SingleShot, std::time::Duration::from_secs(minutes * 60), move || {
                        sleep_step.set(0);
                        pause();
                    });
                    format!("Sleeping in {minutes} minutes")
                }
                4 => {
                    *stop_after.borrow_mut() = ui.get_now().uri.to_string();
                    let (pause, ctx, sleep_step, stop_after, weak) =
                        (pause.clone(), ctx.clone(), sleep_step.clone(), stop_after.clone(), ui.as_weak());
                    let repeat = sleep.clone();
                    sleep.start(TimerMode::Repeated, std::time::Duration::from_millis(200), move || {
                        let Some(ui) = weak.upgrade() else { return };
                        let left = {
                            let p = ctx.play.lock().unwrap();
                            p.duration.saturating_sub(position(&p))
                        };
                        if left < 700 || ui.get_now().uri != stop_after.borrow().as_str() {
                            repeat.stop();
                            sleep_step.set(0);
                            pause();
                        }
                    });
                    "Stopping after this song".into()
                }
                _ => "Sleep timer off".to_string(),
            };
            ui.invoke_toast(note.into());
        });
    }
    {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        ui.global::<Menu>().on_opened(move |track| {
            let Some(ui) = weak.upgrade() else { return };
            ui.global::<Menu>().set_liked(false);
            check_liked(&ui, &ctx, track.uri.to_string(), |ui, uri, liked| {
                if ui.global::<Menu>().get_track().uri == uri {
                    ui.global::<Menu>().set_liked(liked);
                }
            });
        });
    }

    {
        let (weak, shared) = (ui.as_weak(), ctx.clone());
        ui.global::<Menu>().on_list_opened(move |shelf, index| {
            let Some(ui) = weak.upgrade() else { return };
            let list = match shelf {
                -2 => Some(shared.open.lock().unwrap().clone()),
                -1 => shared.lists.lock().unwrap().get(index as usize).cloned(),
                _ => shared.shelves.lock().unwrap().get(shelf as usize).and_then(|s| match s.items.get(index as usize) {
                    Some(home::Item::List(l)) => Some(l.clone()),
                    _ => None,
                }),
            };
            let Some(list) = list.filter(|l| l.kind != Kind::Artist) else { return };
            let menu = ui.global::<Menu>();
            menu.set_track(Track {
                title: list.name.as_str().into(),
                artist: list.info.as_str().into(),
                art: image_for(&shared, &list.art_url),
                art_url: list.art_url.as_str().into(),
                ..Default::default()
            });
            *shared.menu_list.lock().unwrap() = list;
            menu.set_open(true);
        });
        let (weak, shared) = (ui.as_weak(), ctx.clone());
        ui.global::<Menu>().on_list_action(move |action| {
            let Some(ui) = weak.upgrade() else { return };
            let list = shared.menu_list.lock().unwrap().clone();
            match action.as_str() {
                "open" => open_list(&ui, &shared, list),
                "spotify" => {
                    let _ = open::that(format!("https://open.spotify.com/{}/{}", list.kind.name(), list.id));
                }
                _ => list_action(&ui, &shared, list, action.to_string()),
            }
        });
    }

    // The mini player is a second window that mirrors the main one.
    let mini = Rc::new(MiniPlayer::new()?);
    {
        macro_rules! forward {
            ($on:ident, $invoke:ident) => {{
                let weak = ui.as_weak();
                mini.$on(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.$invoke();
                    }
                });
            }};
        }
        forward!(on_toggle, invoke_toggle);
        forward!(on_next, invoke_next);
        forward!(on_prev, invoke_prev);
        let weak = ui.as_weak();
        mini.on_like(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_toggle_like(ui.get_now().uri);
            }
        });
        let weak = ui.as_weak();
        mini.on_seek(move |v| {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_seek(v);
            }
        });
        let weak = ui.as_weak();
        mini.on_show_main(move || {
            if let Some(ui) = weak.upgrade() {
                let _ = ui.show();
                ui.window().set_minimized(false);
            }
        });
        let mini = mini.clone();
        ui.on_open_mini(move || {
            let _ = mini.show();
        });
    }
    let mirror = Timer::default();
    {
        let (weak, ctx, mini) = (ui.as_weak(), ctx.clone(), mini.clone());
        mirror.start(TimerMode::Repeated, std::time::Duration::from_millis(100), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !mini.window().is_visible() {
                return;
            }
            mini.global::<T>().set_mono(ui.global::<T>().get_mono());
            mini.global::<T>().set_hot(ui.global::<T>().get_hot());
            mini.set_now(ui.get_now());
            mini.set_playing(ui.get_playing());
            mini.set_liked(ui.get_liked());
            mini.set_progress(ui.get_progress());
            let lyrics = ctx.lyrics.lock().unwrap();
            let at = ui.get_lyric_line().max(0) as isize;
            let lines: Vec<SharedString> = (at - 2..=at + 2)
                .map(|i| usize::try_from(i).ok().and_then(|i| lyrics.lines.get(i)).map_or_else(String::new, |l| plain_line(&l.words)).into())
                .collect();
            let hint = match (lyrics.lines.is_empty(), lyrics.plain.is_empty()) {
                (false, _) => SharedString::default(),
                (true, false) => "This song has no synced lyrics.".into(),
                (true, true) => ui.get_lyrics_hint(),
            };
            mini.set_lines(ModelRc::from(Rc::new(VecModel::from(lines))));
            mini.set_hint(hint);
        });
    }

    on!(on_play_index, |ui, ctx, index| {
        play_index(&ui, &ctx, index as usize);
    });
    on!(on_need_art, |ui, ctx, index| {
        let tracks = ui.get_tracks();
        if let Some(t) = tracks.row_data(index as usize) {
            ctx.art.get(&t.art_url);
        }
    });
    on!(on_need_playlist_art, |ui, ctx, index| {
        if let Some(p) = ui.get_playlists().row_data(index as usize) {
            ctx.art.get(&p.art_url);
        }
    });
    on!(on_toggle, |ui, ctx| {
        if ctx.demo.load(Ordering::SeqCst) {
            let mut p = ctx.play.lock().unwrap();
            p.position = position(&p);
            p.since = Instant::now();
            p.paused = !p.paused;
            ui.set_playing(!p.paused);
        } else if ctx.dirty.load(Ordering::SeqCst) {
            let at = position(&ctx.play.lock().unwrap());
            send_queue(&ui, &ctx, at);
        } else {
            run(&ctx, "control('toggle')".into());
        }
    });
    on!(on_next, |ui, ctx| {
        let own = ctx.demo.load(Ordering::SeqCst)
            || (ctx.dirty.load(Ordering::SeqCst) && !ui.get_playing())
            || ctx.stale.load(Ordering::SeqCst);
        if !(own && step_own(&ui, &ctx, 1)) {
            run(&ctx, "control('next')".into());
        }
    });
    on!(on_prev, |ui, ctx| {
        // Early in a song "previous" means the one before; with an edited queue that is ours to pick.
        let early = ctx.stale.load(Ordering::SeqCst) && position(&ctx.play.lock().unwrap()) < 3000;
        if early || ctx.demo.load(Ordering::SeqCst) || (ctx.dirty.load(Ordering::SeqCst) && !ui.get_playing()) {
            step_own(&ui, &ctx, -1);
        } else {
            run(&ctx, "control('prev')".into());
        }
    });
    on!(on_seek, |ui, ctx, fraction| {
        let target = {
            let mut p = ctx.play.lock().unwrap();
            p.position = (p.duration as f32 * fraction) as u64;
            p.since = Instant::now();
            p.position
        };
        ui.set_progress(fraction);
        run(&ctx, format!("control('seek', {target})"));
    });
    on!(on_set_volume, |ui, ctx, value| {
        ui.set_volume(value);
        run(&ctx, format!("control('volume', {value})"));
        save_prefs(&ui);
    });
    on!(on_mode_changed, |ui, ctx| {
        save_prefs(&ui);
        let device = ctx.play.lock().unwrap().device.clone();
        let repeat = ["off", "context", "track"][ui.get_repeat().rem_euclid(3) as usize];
        if !ctx.demo.load(Ordering::SeqCst) && !device.is_empty() {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = ctx.api.set_mode(&device, false, repeat);
            });
        }
    });
    on!(on_shuffle_changed, |ui, ctx| {
        ctx.queue.lock().unwrap().shuffle(ui.get_shuffle());
        save_prefs(&ui);
        if ctx.queue.lock().unwrap().current().is_some() {
            queue_edited(&ui, &ctx);
        }
    });
    on!(on_stats_range, |ui, ctx| {
        load_stats(&ui, &ctx);
    });
    on!(on_stats_source, |ui, ctx| {
        show_stats_page(&ui, &ctx);
    });
    on!(on_play_track, |ui, ctx, track| {
        // Carry on through the list on screen; a song picked elsewhere plays on its own.
        let at = ctx.songs.lock().unwrap().iter().position(|s| s.uri == track.uri.as_str());
        match at {
            Some(at) => play_index(&ui, &ctx, at),
            None => play_from(&ui, &ctx, vec![song_of(&track)], 0),
        }
    });
    on!(on_queue_track, |ui, ctx, track, next| {
        let toast = if next { "Playing next" } else { "Added to queue" };
        let now = ui.get_now();
        let (idle, ours) = {
            let q = ctx.queue.lock().unwrap();
            let ours = q.current().is_some_and(|s| s.uri == now.uri.as_str() || (now.title == s.title.as_str() && now.artist == s.artist.as_str()));
            (q.current().is_none(), ours)
        };
        // Music this app did not order (a Spotify mix, another device) keeps going:
        // the song joins Spotify's own queue instead.
        let elsewhere = !ours && !now.uri.is_empty() && !ctx.demo.load(Ordering::SeqCst) && !ctx.dirty.load(Ordering::SeqCst);
        if elsewhere {
            let device = ctx.play.lock().unwrap().device.clone();
            let (ctx, weak, uri) = (ctx.clone(), ui.as_weak(), track.uri.to_string());
            std::thread::spawn(move || {
                let result = ctx.api.add_to_spotify_queue(&device, &uri);
                on_ui(&weak, move |ui| ui.invoke_toast(result.err().unwrap_or_else(|| toast.into()).into()));
            });
            return;
        }
        ctx.queue.lock().unwrap().add(song_of(&track), next);
        if idle {
            send_queue(&ui, &ctx, 0);
        } else {
            queue_edited(&ui, &ctx);
        }
        ui.invoke_toast(toast.into());
    });
    on!(on_move_row, |ui, ctx, from, to| {
        let count = ctx.songs.lock().unwrap().len() as i32;
        let (from, to) = (from, to.clamp(0, (count - 1).max(0)));
        if from == to {
            return;
        }
        if ui.get_page() == "queue" {
            if ctx.queue.lock().unwrap().move_upcoming(from as usize, to as usize) {
                queue_edited(&ui, &ctx);
            }
        } else if ui.get_page() == "playlist" && ui.get_in_order() && ui.get_filter().is_empty() && ui.get_sort() == 0 {
            let id = ctx.open.lock().unwrap().id.clone();
            let before = if to > from { to + 1 } else { to };
            let body = serde_json::json!({ "range_start": from, "insert_before": before });
            edit_list(&ui, &ctx, "PUT", format!("/playlists/{id}/items"), body, "Playlist reordered");
        }
    });
    on!(on_remove_row, |ui, ctx, index| {
        if ui.get_page() == "queue" {
            ctx.queue.lock().unwrap().remove_upcoming(index as usize);
            queue_edited(&ui, &ctx);
        } else if let Some(song) = ctx.songs.lock().unwrap().get(index as usize).cloned() {
            let id = ctx.open.lock().unwrap().id.clone();
            let body = serde_json::json!({ "items": [{ "uri": song.uri }] });
            edit_list(&ui, &ctx, "DELETE", format!("/playlists/{id}/items"), body, "Removed from playlist");
        }
    });
    on!(on_load_my_lists, |ui, ctx| {
        ui.set_my_lists(ModelRc::default());
        if ctx.demo.load(Ordering::SeqCst) {
            let rows: Vec<Playlist> = demo::lists()
                .iter()
                .map(|l| Playlist { name: l.name.as_str().into(), id: l.id.as_str().into(), ..Default::default() })
                .collect();
            return ui.set_my_lists(ModelRc::from(Rc::new(VecModel::from(rows))));
        }
        let (ctx, weak) = (ctx.clone(), ui.as_weak());
        std::thread::spawn(move || {
            let result = ctx.api.get("/me").and_then(|me| Ok((me, ctx.api.get("/me/playlists?limit=50")?)));
            on_ui(&weak, move |ui| match result {
                Err(e) => ui.invoke_toast(e.into()),
                Ok((me, lists)) => {
                    let me = me["id"].as_str().unwrap_or_default();
                    let rows: Vec<Playlist> = api::lists(&lists["items"])
                        .iter()
                        .filter(|l| l.owner == me || l.collaborative)
                        .map(|l| Playlist { name: l.name.as_str().into(), id: l.id.as_str().into(), ..Default::default() })
                        .collect();
                    ui.set_my_lists(ModelRc::from(Rc::new(VecModel::from(rows))));
                }
            });
        });
    });
    on!(on_add_to_list, |ui, ctx, id, track| {
        let body = serde_json::json!({ "uris": [track.uri.as_str()] });
        edit_list(&ui, &ctx, "POST", format!("/playlists/{id}/items"), body, "Added to playlist");
    });
    on!(on_new_list, |ui, ctx, name, track| {
        if name.trim().is_empty() {
            return;
        }
        if ctx.demo.load(Ordering::SeqCst) {
            return ui.invoke_toast("Playlists can't be changed in the demo".into());
        }
        let (ctx, weak, name, uri) = (ctx.clone(), ui.as_weak(), name.trim().to_string(), track.uri.to_string());
        std::thread::spawn(move || {
            // The new playlist's id is needed, so look it up by listing again (newest is first).
            let result = ctx
                .api
                .send("POST", "/me/playlists", serde_json::json!({ "name": name }))
                .and_then(|_| ctx.api.get("/me/playlists?limit=10"))
                .and_then(|v| {
                    let list = api::lists(&v["items"]).into_iter().find(|l| l.name == name).ok_or("Playlist not found")?;
                    ctx.api.send("POST", &format!("/playlists/{}/items", list.id), serde_json::json!({ "uris": [uri] }))
                });
            on_ui(&weak, move |ui| match result {
                Ok(()) => ui.invoke_toast("Playlist created".into()),
                Err(e) => ui.invoke_toast(e.into()),
            });
        });
    });
    on!(on_rename_list, |ui, ctx, name| {
        ui.set_renaming(false);
        let name = name.trim().to_string();
        let id = ctx.open.lock().unwrap().id.clone();
        if name.is_empty() || ctx.demo.load(Ordering::SeqCst) {
            return;
        }
        ctx.open.lock().unwrap().name = name.clone();
        ui.set_headline(name.as_str().into());
        edit_list(&ui, &ctx, "PUT", format!("/playlists/{id}"), serde_json::json!({ "name": name }), "Renamed");
    });
    on!(on_open_track, |_ui, _ctx, track| {
        if let Some(id) = track.uri.strip_prefix("spotify:track:") {
            let _ = open::that(format!("https://open.spotify.com/track/{id}"));
        }
    });

    let prefs = store::load_prefs();
    ui.set_volume(prefs["volume"].as_f64().unwrap_or(0.7) as f32);
    ui.set_shuffle(prefs["shuffle"].as_bool().unwrap_or(false));
    ui.set_repeat(prefs["repeat"].as_i64().unwrap_or(0) as i32);
    ui.set_aura(prefs["aura"].as_bool().unwrap_or(true));
    ui.set_autoplay(prefs["autoplay"].as_bool().unwrap_or(true));
    ui.set_grain(aura::grain());
    aura::listen();

    // Moves the aura while music plays and fades its colour to each new cover.
    let glow = Timer::default();
    {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        let start = (aura::DEFAULT.0 as f32, aura::DEFAULT.1 as f32, aura::DEFAULT.2 as f32);
        let (mut colour, mut goal) = (start, aura::DEFAULT);
        let mut cover = SharedString::default();
        let mut song = SharedString::default();
        let (mut phase, mut beat, mut shown, mut time) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let mut mood = aura::Mood::default();
        let mut scene = aura::Scene::default();
        scene.reseed("");
        let blobs = Rc::new(VecModel::from(vec![Glow::default(); aura::BLOBS]));
        ui.set_glows(ModelRc::from(blobs.clone()));
        glow.start(TimerMode::Repeated, std::time::Duration::from_millis(40), move || {
            let Some(ui) = weak.upgrade() else { return };
            let now = ui.get_now();
            if now.uri != song {
                song = now.uri.clone();
                scene.reseed(&song);
            }
            if now.art_url != cover {
                if let Some(pixels) = now.art.to_rgba8() {
                    goal = aura::accent(pixels.as_slice());
                    cover = now.art_url;
                    ui.global::<T>().set_mono(goal == aura::MONO);
                }
            }
            let ease = |from: f32, to: u8| from + (to as f32 - from) * 0.08;
            colour = (ease(colour.0, goal.0), ease(colour.1, goal.1), ease(colour.2, goal.2));
            let tint = (colour.0.round() as u8, colour.1.round() as u8, colour.2.round() as u8);
            ui.global::<T>().set_hot(slint::Color::from_rgb_u8(tint.0, tint.1, tint.2));
            let target = *ctx.mood.lock().unwrap();
            let glide = |from: f32, to: f32| from + (to - from) * 0.02;
            mood = aura::Mood {
                speed: glide(mood.speed, target.speed),
                swell: glide(mood.swell, target.swell),
                turn: glide(mood.turn, target.turn),
            };
            let hit = aura::take_hit();
            let playing = ui.get_playing();
            if playing {
                // Rises over a few frames and falls slowly, so a beat breathes rather than flashes.
                beat = (beat * 0.9).max(hit);
                shown += (beat - shown) * 0.45;
                phase += 0.006 + shown * 0.012;
                time += 0.014 * mood.speed;
                ui.set_aura_phase(phase);
                ui.set_aura_beat(shown);
            }
            if !ui.get_aura() {
                return;
            }
            for (i, b) in scene.frame(time, shown, mood).into_iter().enumerate() {
                // The cover's colour leads; the genre picks its companions.
                let c = aura::turn(tint, [0.0, 1.0, -0.6, 0.5][i] * mood.turn);
                let next = Glow { x: b.x, y: b.y, size: b.size, light: b.light, tint: slint::Color::from_rgb_u8(c.0, c.1, c.2) };
                if blobs.row_data(i).as_ref() != Some(&next) {
                    blobs.set_row_data(i, next);
                }
            }
        });
    }

    // Word highlighting needs a faster clock, but only while the lyrics are open.
    let karaoke = Timer::default();
    {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        let mut song = slint::SharedString::default();
        let mut cols = 0;
        let mini = mini.clone();
        karaoke.start(TimerMode::Repeated, std::time::Duration::from_millis(33), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !(ui.get_expanded() && ui.get_lyrics_open() || mini.window().is_visible()) {
                song = Default::default();
                return;
            }
            let uri = ui.get_now().uri;
            if uri != song {
                song = uri;
                cols = ui.get_lyric_cols();
                load_lyrics(&ui, &ctx);
            } else if cols != ui.get_lyric_cols() {
                cols = ui.get_lyric_cols();
                lay_lyrics(&ui, &ctx);
            }
            let at = position(&ctx.play.lock().unwrap()) as i32;
            ui.set_position_ms(at);
            let lines = ui.get_lyrics();
            let current = (0..lines.row_count())
                .take_while(|i| lines.row_data(*i).is_some_and(|l| l.start <= at))
                .last()
                .map_or(-1, |i| i as i32);
            ui.set_lyric_line(current);
            ui.set_lyric_row(lines.row_data(current.max(0) as usize).map_or(0, |l| l.row));
        });
    }

    // Keeps the progress bar moving between player updates.
    let ticker = Timer::default();
    {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        let armed = Rc::new(std::cell::Cell::new(false));
        let mut big = String::new();
        ticker.start(TimerMode::Repeated, std::time::Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else { return };
            let want = if ui.get_expanded() { art::hq(&ui.get_now().art_url) } else { big.clone() };
            if want != big {
                ui.set_big_art(image_for(&ctx, &want));
                big = want;
            }
            if ui.get_playing() {
                let now = ui.get_now();
                let mut stats = ctx.stats.lock().unwrap();
                if stats.tick(&now.uri, &now.title, &now.artist, 250) && !ctx.demo.load(Ordering::SeqCst) {
                    stats.save();
                }
            }
            if ctx.demo.load(Ordering::SeqCst) && ui.get_playing() {
                let ended = {
                    let p = ctx.play.lock().unwrap();
                    p.duration > 0 && position(&p) >= p.duration
                };
                if ended && ui.get_repeat() == 2 {
                    let mut p = ctx.play.lock().unwrap();
                    (p.position, p.since) = (0, Instant::now());
                } else if ended {
                    step_own(&ui, &ctx, 1);
                }
            }
            let left = {
                let p = ctx.play.lock().unwrap();
                p.duration.saturating_sub(position(&p))
            };
            if ctx.stale.load(Ordering::SeqCst) && ui.get_playing() && ui.get_repeat() != 2 && left < 1500 && !armed.get() {
                armed.set(true);
                let (weak, ctx, armed, uri) = (weak.clone(), ctx.clone(), armed.clone(), ui.get_now().uri);
                // Just before the end, so Spotify has no time to start the old next song.
                Timer::single_shot(std::time::Duration::from_millis(left.saturating_sub(350)), move || {
                    armed.set(false);
                    let Some(ui) = weak.upgrade() else { return };
                    let same = ui.get_now().uri == uri && ui.get_playing() && ctx.stale.load(Ordering::SeqCst);
                    let near = {
                        let p = ctx.play.lock().unwrap();
                        p.duration.saturating_sub(position(&p)) < 900
                    };
                    if same && near && !step_own(&ui, &ctx, 1) {
                        ctx.stale.store(false, Ordering::SeqCst);
                        run(&ctx, "control('pause')".into());
                    }
                });
            }
            let p = ctx.play.lock().unwrap();
            if p.duration > 0 {
                let at = position(&p);
                ui.set_progress(at as f32 / p.duration as f32);
                ui.set_elapsed(clock(at));
            }
        });
    }

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--demo") {
        ui.invoke_demo();
    } else if let (Some((id, refresh)), true) = (saved_session(), server_ok) {
        ui.set_client_id(id.as_str().into());
        ctx.api.restore(id, refresh);
        start_audio(ui.as_weak(), ctx.clone());
        enter(&ui, &ctx);
        restore_session(&ui, &ctx);
    }

    ui.run()?;
    save_session(&ctx);
    if !ctx.demo.load(Ordering::SeqCst) {
        ctx.stats.lock().unwrap().save();
    }
    Ok(())
}
