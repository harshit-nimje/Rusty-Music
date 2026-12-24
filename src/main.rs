#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod art;
mod audio;
mod demo;
mod home;
mod lyrics;
mod stats;
mod store;

use api::{Api, List, Song};
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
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
    queue: Mutex<Vec<Song>>,
    /// Demo mode's own "add to queue" list; Spotify keeps the real one.
    up_next: Mutex<Vec<Song>>,
    stats: Mutex<stats::Stats>,
    art: art::Art,
    audio: Mutex<Option<audio::Audio>>,
    generation: AtomicU64,
    demo: std::sync::atomic::AtomicBool,
}

type Ctx = Arc<Shared>;

fn clock(ms: u64) -> SharedString {
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60).into()
}

fn on_ui(ui: &Weak<App>, f: impl FnOnce(App) + Send + 'static) {
    let _ = ui.upgrade_in_event_loop(f);
}

fn image_for(ctx: &Ctx, url: &str) -> slint::Image {
    ctx.art.get(url).map(slint::Image::from_rgba8).unwrap_or_default()
}

fn row(ctx: &Ctx, s: &Song) -> Track {
    Track {
        title: s.title.as_str().into(),
        artist: s.artist.as_str().into(),
        album: s.album.as_str().into(),
        time: clock(s.ms),
        uri: s.uri.as_str().into(),
        ms: s.ms as i32,
        art_url: s.art_url.as_str().into(),
        art: image_for(ctx, &s.art_url),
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
    }
}

fn show_stats(ui: &App, ctx: &Ctx) {
    let s = ctx.stats.lock().unwrap();
    let bars = |map| {
        let top = stats::top(map);
        let most = top.first().map_or(1, |t| t.1) as f32;
        let rows: Vec<Stat> = top
            .into_iter()
            .map(|(name, n)| Stat { name: name.into(), count: n as i32, share: n as f32 / most })
            .collect();
        ModelRc::from(Rc::new(VecModel::from(rows)))
    };
    ui.set_stat_minutes((s.ms / 60_000).to_string().into());
    ui.set_stat_plays(s.songs.values().sum::<u64>().to_string().into());
    ui.set_stat_artists(s.artists.len().to_string().into());
    ui.set_top_songs(bars(&s.songs));
    ui.set_top_artists(bars(&s.artists));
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
                    let (uri, ms, artist) = match item {
                        home::Item::Song(s) => (s.uri.as_str(), s.ms, s.artist.as_str()),
                        home::Item::List(_) => ("", 0, ""),
                    };
                    Card {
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
    for shelf in ui.get_shelves().iter() {
        for i in 0..shelf.cards.row_count() {
            if let Some(mut c) = shelf.cards.row_data(i).filter(|c| c.art_url == url) {
                c.art = image.clone();
                shelf.cards.set_row_data(i, c);
            }
        }
    }
    let mut now = ui.get_now();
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

fn open_page(ui: &App, ctx: &Ctx, page: &str) {
    ctx.generation.fetch_add(1, Ordering::SeqCst);
    ui.set_busy(false);
    ui.set_status("".into());
    ui.set_page(page.into());
    let title = match page {
        "home" => "Home",
        "liked" => "Liked",
        "recent" => "Recent",
        "playlists" => "Playlists",
        "search" => "Search",
        "queue" => "Queue",
        "stats" => "Your stats",
        _ => "About",
    };
    ui.set_headline(title.into());
    show_songs(ui, ctx, Vec::new());
    if page == "stats" {
        return show_stats(ui, ctx);
    }
    if ctx.demo.load(Ordering::SeqCst) {
        match page {
            "playlists" => show_lists(ui, ctx, demo::lists()),
            "about" | "search" => {}
            "queue" => {
                let next = ctx.up_next.lock().unwrap().clone();
                show_songs(ui, ctx, next);
            }
            "home" => show_shelves(ui, ctx, home::demo()),
            _ => show_songs(ui, ctx, demo::songs()),
        }
        return;
    }
    match page {
        // The last shelves stay on screen while fresh ones load.
        "home" => load(ui, ctx, home::fetch, |ui, ctx, (shelves, note)| {
            show_shelves(ui, ctx, shelves);
            ui.set_status(note.unwrap_or_default().into());
        }),
        "liked" => load(
            ui,
            ctx,
            |api| {
                let mut all = Vec::new();
                // ponytail: first 200 liked songs; page on scroll if that is not enough.
                for offset in (0..200).step_by(50) {
                    let v = api.get(&format!("/me/tracks?limit=50&offset={offset}"))?;
                    all.extend(api::songs(&v["items"]));
                    if v["next"].is_null() {
                        break;
                    }
                }
                Ok(all)
            },
            |ui, ctx, songs| show_songs(ui, ctx, songs),
        ),
        "recent" => load(
            ui,
            ctx,
            |api| Ok(api::songs(&api.get("/me/player/recently-played?limit=50")?["items"])),
            |ui, ctx, songs| show_songs(ui, ctx, songs),
        ),
        "queue" => load(
            ui,
            ctx,
            |api| Ok(api::songs(&api.get("/me/player/queue")?["queue"])),
            |ui, ctx, songs| show_songs(ui, ctx, songs),
        ),
        "playlists" => load(
            ui,
            ctx,
            |api| Ok(api::lists(&api.get("/me/playlists?limit=50")?["items"])),
            |ui, ctx, lists| show_lists(ui, ctx, lists),
        ),
        _ => {}
    }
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
                title: text("title"),
                artist: text("artist"),
                album: text("album"),
                ms: msg["duration"].as_u64().unwrap_or(0),
                uri: text("uri"),
                art_url: text("art"),
            };
            let paused = msg["paused"].as_bool().unwrap_or(true);
            {
                let mut p = ctx.play.lock().unwrap();
                p.position = msg["position"].as_u64().unwrap_or(0);
                p.duration = song.ms;
                p.since = Instant::now();
                p.paused = paused;
            }
            let ctx = ctx.clone();
            on_ui(ui, move |ui| {
                ui.set_now(row(&ctx, &song));
                ui.set_playing(!paused);
            });
        }
        _ => {}
    }
}

fn run(ctx: &Ctx, script: String) {
    if let Some(audio) = ctx.audio.lock().unwrap().as_ref() {
        audio.run(script);
    }
}

/// Splits a line into rows that fit the lyrics column.
fn wrap(words: &[lyrics::Word]) -> Vec<Vec<LyricWord>> {
    let mut rows: Vec<Vec<LyricWord>> = vec![Vec::new()];
    let mut used = 0;
    for w in words {
        let len = w.text.chars().count() + 1;
        if used + len > 20 && used > 0 {
            rows.push(Vec::new());
            used = 0;
        }
        used += len;
        let word = LyricWord { text: w.text.as_str().into(), start: w.start as i32, end: w.end as i32 };
        rows.last_mut().unwrap().push(word);
    }
    rows
}

fn show_lyrics(ui: &App, found: lyrics::Lyrics, hint: &str) {
    let mut top = 0;
    let rows: Vec<LyricLine> = found
        .lines
        .iter()
        .map(|l| {
            let wrapped: Vec<LyricRow> = wrap(&l.words)
                .into_iter()
                .map(|words| LyricRow { words: ModelRc::from(Rc::new(VecModel::from(words))) })
                .collect();
            let height = wrapped.len() as i32 * 42 + 26;
            let line = LyricLine { start: l.start as i32, top, height, rows: ModelRc::from(Rc::new(VecModel::from(wrapped))) };
            top += height;
            line
        })
        .collect();
    ui.set_lyrics_hint(hint.into());
    ui.set_lyrics_plain(found.plain.into());
    ui.set_lyric_line(-1);
    ui.set_lyric_top(0);
    ui.set_lyrics(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn load_lyrics(ui: &App, ctx: &Ctx) {
    let now = ui.get_now();
    if ctx.demo.load(Ordering::SeqCst) {
        return show_lyrics(ui, lyrics::Lyrics { lines: lyrics::parse(demo::LYRICS), plain: String::new() }, "");
    }
    if now.uri.is_empty() {
        return show_lyrics(ui, Default::default(), "Play a song to see its lyrics.");
    }
    show_lyrics(ui, Default::default(), "Finding lyrics…");
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = lyrics::load(&now.artist, &now.title, now.ms.max(0) as u64);
        on_ui(&weak, move |ui| {
            // The song may have changed while this was downloading.
            if ui.get_now().uri != now.uri {
                return;
            }
            match result {
                Ok(found) if found == Default::default() => show_lyrics(&ui, found, "No lyrics found for this song."),
                Ok(found) => show_lyrics(&ui, found, ""),
                Err(_) => show_lyrics(&ui, Default::default(), "Couldn't reach the lyrics service. Close and reopen to retry."),
            }
        });
    });
}

fn play_index(ui: &App, ctx: &Ctx, index: usize) {
    let songs = ctx.songs.lock().unwrap().clone();
    play_from(ui, ctx, songs, index);
}

fn play_from(ui: &App, ctx: &Ctx, songs: Vec<Song>, index: usize) {
    let Some(song) = songs.get(index) else { return };
    *ctx.queue.lock().unwrap() = songs.clone();
    if ctx.demo.load(Ordering::SeqCst) {
        let mut p = ctx.play.lock().unwrap();
        (p.position, p.duration, p.since, p.paused) = (0, song.ms, Instant::now(), false);
        ui.set_now(row(ctx, song));
        ui.set_playing(true);
        return;
    }
    let device = ctx.play.lock().unwrap().device.clone();
    if device.is_empty() {
        ui.set_status("The player is still starting. Try again in a moment.".into());
        return;
    }
    let start = index.saturating_sub(20);
    let uris: Vec<String> = songs[start..].iter().take(70).map(|s| s.uri.clone()).collect();
    let (ctx, weak) = (ctx.clone(), ui.as_weak());
    std::thread::spawn(move || {
        if let Err(e) = ctx.api.play(&device, &uris, index - start) {
            on_ui(&weak, move |ui| ui.set_status(e.into()));
        }
    });
}

fn position(p: &Playback) -> u64 {
    let moved = if p.paused { 0 } else { p.since.elapsed().as_millis() as u64 };
    (p.position + moved).min(p.duration)
}

fn step_demo(ui: &App, ctx: &Ctx, by: isize) {
    let queued = {
        let mut next = ctx.up_next.lock().unwrap();
        (by > 0 && !next.is_empty()).then(|| next.remove(0))
    };
    if let Some(song) = queued {
        ui.set_now(row(ctx, &song));
        ui.set_playing(true);
        let mut p = ctx.play.lock().unwrap();
        (p.position, p.duration, p.since, p.paused) = (0, song.ms, Instant::now(), false);
        return;
    }
    let queue = ctx.queue.lock().unwrap().clone();
    if queue.is_empty() {
        return;
    }
    let uri = ui.get_now().uri;
    let at = queue.iter().position(|s| s.uri == uri.as_str()).unwrap_or(0);
    let next = (at as isize + by).rem_euclid(queue.len() as isize) as usize;
    play_from(ui, ctx, queue, next);
}

fn open_list(ui: &App, ctx: &Ctx, list: List) {
    ctx.generation.fetch_add(1, Ordering::SeqCst);
    ui.set_page("playlist".into());
    ui.set_headline(list.name.as_str().into());
    ui.set_status("".into());
    show_songs(ui, ctx, Vec::new());
    if ctx.demo.load(Ordering::SeqCst) {
        show_songs(ui, ctx, demo::songs().into_iter().filter(|s| s.album == list.name).collect());
        return;
    }
    load(
        ui,
        ctx,
        move |api| Ok(api::songs(&api.get(&format!("/playlists/{}/items?limit=50", list.id))?["items"])),
        |ui, ctx, songs| show_songs(ui, ctx, songs),
    );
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
        up_next: Default::default(),
        stats: Mutex::new(stats::Stats::load()),
        art,
        audio: Default::default(),
        generation: Default::default(),
        demo: Default::default(),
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
        *ctx.stats.lock().unwrap() = Default::default();
        enter(&ui, &ctx);
        play_from(&ui, &ctx, demo::songs(), 0);
    });
    on!(on_logout, |ui, ctx| {
        if !ctx.demo.swap(false, Ordering::SeqCst) {
            run(&ctx, "player && player.disconnect()".into());
            store::forget();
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
        show_songs(&ui, &ctx, Vec::new());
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
        let (weak, ctx, query) = (ui.as_weak(), ctx.clone(), query.to_string());
        debounce.start(TimerMode::SingleShot, std::time::Duration::from_millis(280), move || {
            let Some(ui) = weak.upgrade() else { return };
            let needle = query.trim().to_lowercase();
            if ui.get_page() != "search" || needle.is_empty() {
                return;
            }
            if ctx.demo.load(Ordering::SeqCst) {
                let found = demo::songs()
                    .into_iter()
                    .filter(|s| format!("{} {}", s.title, s.artist).to_lowercase().contains(&needle))
                    .collect();
                show_songs(&ui, &ctx, found);
                return;
            }
            let q: String = url::form_urlencoded::byte_serialize(needle.as_bytes()).collect();
            load(
                &ui,
                &ctx,
                move |api| {
                    Ok(api::songs(&api.get(&format!("/search?type=track&limit=10&q={q}"))?["tracks"]["items"]))
                },
                |ui, ctx, songs| show_songs(ui, ctx, songs),
            );
        });
    });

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
        } else {
            run(&ctx, "control('toggle')".into());
        }
    });
    on!(on_next, |ui, ctx| {
        if ctx.demo.load(Ordering::SeqCst) {
            step_demo(&ui, &ctx, 1);
        } else {
            run(&ctx, "control('next')".into());
        }
    });
    on!(on_prev, |ui, ctx| {
        if ctx.demo.load(Ordering::SeqCst) {
            step_demo(&ui, &ctx, -1);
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
    });
    on!(on_play_track, |ui, ctx, track| {
        // Carry on through the list on screen; a song picked elsewhere plays on its own.
        let at = ctx.songs.lock().unwrap().iter().position(|s| s.uri == track.uri.as_str());
        match at {
            Some(at) => play_index(&ui, &ctx, at),
            None => play_from(&ui, &ctx, vec![song_of(&track)], 0),
        }
    });
    on!(on_queue_track, |ui, ctx, track| {
        let song = song_of(&track);
        if ctx.demo.load(Ordering::SeqCst) {
            ctx.up_next.lock().unwrap().push(song);
            ui.invoke_toast("Added to queue".into());
            return;
        }
        let device = ctx.play.lock().unwrap().device.clone();
        if device.is_empty() {
            ui.invoke_toast("The player is still starting".into());
            return;
        }
        let (ctx, weak) = (ctx.clone(), ui.as_weak());
        std::thread::spawn(move || {
            let result = ctx.api.add_to_queue(&device, &song.uri);
            on_ui(&weak, move |ui| match result {
                Ok(()) => ui.invoke_toast("Added to queue".into()),
                Err(e) => ui.invoke_toast(e.into()),
            });
        });
    });
    on!(on_open_track, |_ui, _ctx, track| {
        if let Some(id) = track.uri.strip_prefix("spotify:track:") {
            let _ = open::that(format!("https://open.spotify.com/track/{id}"));
        }
    });

    // Word highlighting needs a faster clock, but only while the lyrics are open.
    let karaoke = Timer::default();
    {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        let mut song = slint::SharedString::default();
        karaoke.start(TimerMode::Repeated, std::time::Duration::from_millis(33), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !(ui.get_expanded() && ui.get_lyrics_open()) {
                song = Default::default();
                return;
            }
            let uri = ui.get_now().uri;
            if uri != song {
                song = uri;
                load_lyrics(&ui, &ctx);
            }
            let at = position(&ctx.play.lock().unwrap()) as i32;
            ui.set_position_ms(at);
            let lines = ui.get_lyrics();
            let current = (0..lines.row_count())
                .take_while(|i| lines.row_data(*i).is_some_and(|l| l.start <= at))
                .last()
                .map_or(-1, |i| i as i32);
            ui.set_lyric_line(current);
            ui.set_lyric_top(lines.row_data(current.max(0) as usize).map_or(0, |l| l.top));
        });
    }

    // Keeps the progress bar moving between player updates.
    let ticker = Timer::default();
    {
        let (weak, ctx) = (ui.as_weak(), ctx.clone());
        ticker.start(TimerMode::Repeated, std::time::Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_playing() {
                let now = ui.get_now();
                let mut stats = ctx.stats.lock().unwrap();
                if stats.tick(&now.uri, &now.title, &now.artist, 250) && !ctx.demo.load(Ordering::SeqCst) {
                    stats.save();
                }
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
    }

    ui.run()?;
    if !ctx.demo.load(Ordering::SeqCst) {
        ctx.stats.lock().unwrap().save();
    }
    Ok(())
}
