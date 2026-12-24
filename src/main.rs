#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod art;
mod aura;
mod audio;
mod demo;
mod home;
mod lyrics;
mod queue;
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
    queue: Mutex<queue::Queue>,
    /// The queue changed while paused and still has to reach Spotify.
    dirty: std::sync::atomic::AtomicBool,
    /// The open playlist, for renaming and reordering.
    open: Mutex<List>,
    me: Mutex<String>,
    /// Plays heard in this app, counted on this PC for the local half of the stats page.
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

fn stat(ctx: &Ctx, name: &str, sub: &str, url: &str) -> Stat {
    Stat { name: name.into(), sub: sub.into(), art_url: url.into(), art: image_for(ctx, url), ..Default::default() }
}

/// The account's own top lists, as Spotify computes them.
fn load_stats(ui: &App, ctx: &Ctx) {
    let range = ["short_term", "medium_term", "long_term"][ui.get_stat_range().clamp(0, 2) as usize];
    if ctx.demo.load(Ordering::SeqCst) {
        let songs = demo::songs();
        let rows: Vec<Stat> = songs.iter().take(8).map(|s| stat(ctx, &s.title, &s.artist, &s.art_url)).collect();
        ui.set_top_songs(ModelRc::from(Rc::new(VecModel::from(rows.clone()))));
        ui.set_top_artists(ModelRc::from(Rc::new(VecModel::from(rows))));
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
            let songs: Vec<Stat> =
                api::songs(&tracks["items"]).iter().map(|s| stat(ctx, &s.title, &s.artist, &s.art_url)).collect();
            let artists: Vec<Stat> = artists["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    let url = a["images"][1]["url"].as_str().or(a["images"][0]["url"].as_str()).unwrap_or_default();
                    stat(ctx, a["name"].as_str().unwrap_or_default(), "", url)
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
    ui.set_can_reorder(false);
    ui.set_renaming(false);
    if page == "stats" {
        return show_stats_page(ui, ctx);
    }
    // Fall through to Spotify's own queue only when this app did not start the music.
    if page == "queue" && ctx.queue.lock().unwrap().current().is_some() {
        return show_queue(ui, ctx);
    }
    if ctx.demo.load(Ordering::SeqCst) {
        match page {
            "playlists" => show_lists(ui, ctx, demo::lists()),
            "about" | "search" => {}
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

/// Remembers the player choices, and hands shuffle and repeat on.
fn save_prefs(ui: &App) {
    store::save_prefs(serde_json::json!({
        "volume": ui.get_volume(), "shuffle": ui.get_shuffle(), "repeat": ui.get_repeat(), "aura": ui.get_aura()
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
        let q = ctx.queue.lock().unwrap();
        let Some(song) = q.current().cloned() else { return };
        (song, q.window())
    };
    ctx.dirty.store(false, Ordering::SeqCst);
    if ctx.demo.load(Ordering::SeqCst) {
        let mut p = ctx.play.lock().unwrap();
        (p.position, p.duration, p.since, p.paused) = (position_ms, song.ms, Instant::now(), false);
        ui.set_now(row(ctx, &song));
        ui.set_playing(true);
        return;
    }
    let device = ctx.play.lock().unwrap().device.clone();
    if device.is_empty() {
        ui.set_status("The player is still starting. Try again in a moment.".into());
        return;
    }
    let repeat = ["off", "context", "track"][ui.get_repeat().rem_euclid(3) as usize];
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

/// After an edit: resend without losing the place, or wait until playback resumes.
fn queue_edited(ui: &App, ctx: &Ctx) {
    if ui.get_playing() {
        let at = position(&ctx.play.lock().unwrap());
        send_queue(ui, ctx, at);
    } else {
        ctx.dirty.store(true, Ordering::SeqCst);
    }
    if ui.get_page() == "queue" {
        show_queue(ui, ctx);
    }
}

fn position(p: &Playback) -> u64 {
    let moved = if p.paused { 0 } else { p.since.elapsed().as_millis() as u64 };
    (p.position + moved).min(p.duration)
}

fn step_demo(ui: &App, ctx: &Ctx, by: isize) {
    let song = ctx.queue.lock().unwrap().step(by, ui.get_repeat() == 1);
    if song.is_some() {
        send_queue(ui, ctx, 0);
        if ui.get_page() == "queue" {
            show_queue(ui, ctx);
        }
    }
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
                open_list(&ui, &ctx, open);
            }
        });
    });
}

fn open_list(ui: &App, ctx: &Ctx, list: List) {
    ctx.generation.fetch_add(1, Ordering::SeqCst);
    *ctx.open.lock().unwrap() = list.clone();
    ui.set_renaming(false);
    ui.set_can_reorder(false);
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
        move |api| {
            let me = api.get("/me")?["id"].as_str().unwrap_or_default().to_string();
            Ok((me, api::songs(&api.get(&format!("/playlists/{}/items?limit=50", list.id))?["items"])))
        },
        |ui, ctx, (me, songs)| {
            let open = ctx.open.lock().unwrap().clone();
            ui.set_can_reorder(open.owner == me || open.collaborative);
            *ctx.me.lock().unwrap() = me;
            show_songs(ui, ctx, songs);
        },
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
        dirty: Default::default(),
        open: Default::default(),
        me: Default::default(),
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
        // The demo plays are not saved, so start its stats from nothing.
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
        *ctx.queue.lock().unwrap() = Default::default();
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
        } else if ctx.dirty.load(Ordering::SeqCst) {
            let at = position(&ctx.play.lock().unwrap());
            send_queue(&ui, &ctx, at);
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
        let idle = ctx.queue.lock().unwrap().current().is_none();
        ctx.queue.lock().unwrap().add(song_of(&track), next);
        if idle {
            send_queue(&ui, &ctx, 0);
        } else {
            queue_edited(&ui, &ctx);
        }
        ui.invoke_toast(if next { "Playing next".into() } else { "Added to queue".into() });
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
        } else if ui.get_page() == "playlist" {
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
    ui.set_grain(aura::grain());
    aura::listen();

    // Moves the aura while music plays and fades its colour to each new cover.
    let glow = Timer::default();
    {
        let weak = ui.as_weak();
        let mut colour = (aura::DEFAULT.0 as f32, aura::DEFAULT.1 as f32, aura::DEFAULT.2 as f32);
        let mut goal = aura::DEFAULT;
        let mut cover = SharedString::default();
        let (mut phase, mut beat) = (0.0f32, 0.0f32);
        glow.start(TimerMode::Repeated, std::time::Duration::from_millis(40), move || {
            let Some(ui) = weak.upgrade() else { return };
            let now = ui.get_now();
            if now.art_url != cover {
                if let Some(pixels) = now.art.to_rgba8() {
                    goal = aura::accent(pixels.as_slice());
                    cover = now.art_url;
                }
            }
            let ease = |from: f32, to: u8| from + (to as f32 - from) * 0.08;
            let next = (ease(colour.0, goal.0), ease(colour.1, goal.1), ease(colour.2, goal.2));
            if (next.0 - colour.0).abs() + (next.1 - colour.1).abs() + (next.2 - colour.2).abs() > 0.1 {
                colour = next;
                let tint = slint::Color::from_rgb_u8(colour.0 as u8, colour.1 as u8, colour.2 as u8);
                ui.global::<T>().set_hot(tint);
            }
            let hit = aura::take_hit();
            if ui.get_playing() {
                beat = (beat * 0.85).max(hit);
                phase += 0.006 + beat * 0.02;
                ui.set_aura_phase(phase);
                ui.set_aura_beat(beat);
            }
        });
    }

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
            if ctx.demo.load(Ordering::SeqCst) && ui.get_playing() {
                let ended = {
                    let p = ctx.play.lock().unwrap();
                    p.duration > 0 && position(&p) >= p.duration
                };
                if ended && ui.get_repeat() == 2 {
                    let mut p = ctx.play.lock().unwrap();
                    (p.position, p.since) = (0, Instant::now());
                } else if ended {
                    step_demo(&ui, &ctx, 1);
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
