//! Login (OAuth PKCE) and the few Web API calls the app needs.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const REDIRECT: &str = "http://127.0.0.1:8888/callback";
const SCOPES: &str = "streaming user-read-email user-read-private user-read-playback-state \
user-modify-playback-state user-library-read user-read-recently-played user-top-read \
playlist-read-private playlist-read-collaborative playlist-modify-private playlist-modify-public \
user-library-modify user-follow-read user-follow-modify";
const PLAYER_PAGE: &str = include_str!("player.html");

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Artist {
    pub name: String,
    pub id: String,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub ms: u64,
    pub uri: String,
    pub art_url: String,
    pub album_id: String,
    pub artist_id: String,
    /// Every credited artist, so each name can open its own page.
    pub artists: Vec<Artist>,
}

impl Song {
    /// The credited artists; songs saved by older versions only know the first one's ID.
    pub fn people(&self) -> Vec<Artist> {
        if !self.artists.is_empty() {
            return self.artists.clone();
        }
        vec![Artist { name: self.artist.clone(), id: self.artist_id.clone() }]
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub enum Kind {
    #[default]
    Playlist,
    Album,
    Artist,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Playlist => "playlist",
            Kind::Album => "album",
            Kind::Artist => "artist",
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct List {
    pub kind: Kind,
    pub owner: String,
    pub collaborative: bool,
    pub name: String,
    pub info: String,
    pub id: String,
    pub art_url: String,
}

#[derive(Default)]
struct Tokens {
    client_id: String,
    access: String,
    refresh: String,
    expires: Option<Instant>,
}

#[derive(Default)]
pub struct Api {
    tokens: Mutex<Tokens>,
}

fn random() -> String {
    let mut bytes = [0u8; 48];
    getrandom::fill(&mut bytes).expect("no system randomness");
    URL_SAFE_NO_PAD.encode(bytes)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Serves the hidden player page and forwards the OAuth callback query.
pub fn serve(callback: Sender<String>) -> std::io::Result<()> {
    let server = TcpListener::bind("127.0.0.1:8888")?;
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let callback = callback.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = if let Some(query) = path.strip_prefix("/callback?") {
                    let _ = callback.send(query.to_string());
                    "<p style=\"font:20px system-ui\">You can close this tab and return to Rusty Music.</p>"
                } else {
                    PLAYER_PAGE
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            });
        }
    });
    Ok(())
}

impl Api {
    pub fn restore(&self, client_id: String, refresh: String) {
        let mut t = self.tokens.lock().unwrap();
        t.client_id = client_id;
        t.refresh = refresh;
        t.expires = None;
    }

    pub fn saved(&self) -> (String, String) {
        let t = self.tokens.lock().unwrap();
        (t.client_id.clone(), t.refresh.clone())
    }

    pub fn clear(&self) {
        *self.tokens.lock().unwrap() = Tokens::default();
    }

    /// Opens the system browser and waits for Spotify to redirect back.
    pub fn login(
        &self,
        client_id: &str,
        callback: &std::sync::mpsc::Receiver<String>,
    ) -> Result<(), String> {
        let verifier = random();
        let state = random();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let url = url::Url::parse_with_params(
            "https://accounts.spotify.com/authorize",
            &[
                ("client_id", client_id),
                ("response_type", "code"),
                ("redirect_uri", REDIRECT),
                ("scope", SCOPES),
                ("state", &state),
                ("code_challenge_method", "S256"),
                ("code_challenge", &challenge),
            ],
        )
        .map_err(|e| e.to_string())?;
        while callback.try_recv().is_ok() {}
        open::that(url.as_str()).map_err(|e| format!("Could not open a browser: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(180);
        let code = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let query = callback.recv_timeout(left).map_err(|_| "Login timed out.".to_string())?;
            if let Some(code) = parse_callback(&query, &state)? {
                break code;
            }
        };
        self.tokens.lock().unwrap().client_id = client_id.to_string();
        self.exchange(&[
            ("client_id", client_id),
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", REDIRECT),
            ("code_verifier", &verifier),
        ])
    }

    fn exchange(&self, form: &[(&str, &str)]) -> Result<(), String> {
        let mut res = agent()
            .post("https://accounts.spotify.com/api/token")
            .send_form(form.iter().copied())
            .map_err(|e| e.to_string())?;
        let body: Value = res.body_mut().read_json().map_err(|e| e.to_string())?;
        let access = body["access_token"].as_str().ok_or_else(|| {
            format!("Login failed: {}", body["error_description"].as_str().unwrap_or("unknown error"))
        })?;
        let mut t = self.tokens.lock().unwrap();
        t.access = access.to_string();
        if let Some(refresh) = body["refresh_token"].as_str() {
            t.refresh = refresh.to_string();
        }
        let life = body["expires_in"].as_u64().unwrap_or(3600).saturating_sub(60);
        t.expires = Some(Instant::now() + Duration::from_secs(life));
        Ok(())
    }

    pub fn token(&self) -> Result<String, String> {
        let (client_id, refresh) = {
            let t = self.tokens.lock().unwrap();
            if t.expires.is_some_and(|e| e > Instant::now()) {
                return Ok(t.access.clone());
            }
            (t.client_id.clone(), t.refresh.clone())
        };
        self.exchange(&[
            ("client_id", &client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
        ])?;
        Ok(self.tokens.lock().unwrap().access.clone())
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        let auth = format!("Bearer {}", self.token()?);
        let mut res = agent()
            .get(format!("https://api.spotify.com/v1{path}"))
            .header("Authorization", &auth)
            .call()
            .map_err(|e| e.to_string())?;
        // One polite retry when rate limited and the wait is short.
        if res.status().as_u16() == 429 {
            let wait = res.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
            if let Some(wait) = wait.filter(|w| *w <= 5) {
                std::thread::sleep(Duration::from_secs(wait));
                res = agent()
                    .get(format!("https://api.spotify.com/v1{path}"))
                    .header("Authorization", &auth)
                    .call()
                    .map_err(|e| e.to_string())?;
            }
        }
        check(res.status().as_u16())?;
        res.body_mut().read_json().map_err(|e| e.to_string())
    }

    /// Every item of a paged endpoint, up to `cap`. `path` must already contain a `?`.
    pub fn all(&self, path: &str, cap: usize) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for offset in (0..cap).step_by(50) {
            let v = self.get(&format!("{path}&limit=50&offset={offset}"))?;
            out.extend(v["items"].as_array().cloned().unwrap_or_default());
            if v["next"].is_null() {
                break;
            }
        }
        Ok(out)
    }

    /// Is this URI liked, saved or followed?
    pub fn saved_in_library(&self, uri: &str) -> Result<bool, String> {
        Ok(self.get(&format!("/me/library/contains?uris={uri}"))?[0].as_bool().unwrap_or(false))
    }

    pub fn set_in_library(&self, uri: &str, save: bool) -> Result<(), String> {
        let auth = format!("Bearer {}", self.token()?);
        let url = format!("https://api.spotify.com/v1/me/library?uris={uri}");
        let res = if save {
            agent().put(url).header("Authorization", &auth).send_empty()
        } else {
            agent().delete(url).header("Authorization", &auth).call()
        };
        check(res.map_err(|e| e.to_string())?.status().as_u16())
    }

    /// Search results are capped at 10 a page, so ask for a few pages.
    pub fn search(&self, kind: &str, query: &str, pages: usize) -> Result<Vec<Value>, String> {
        let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let mut out = Vec::new();
        for page in 0..pages {
            let v = self.get(&format!("/search?type={kind}&limit=10&offset={}&q={q}", page * 10))?;
            let found = &v[format!("{kind}s")];
            out.extend(found["items"].as_array().cloned().unwrap_or_default());
            if found["next"].is_null() {
                break;
            }
        }
        Ok(out)
    }

    /// Playlist edits: `method` is POST, PUT or DELETE.
    pub fn send(&self, method: &str, path: &str, body: Value) -> Result<(), String> {
        let auth = format!("Bearer {}", self.token()?);
        let url = format!("https://api.spotify.com/v1{path}");
        let request = match method {
            "PUT" => agent().put(url),
            // Spotify wants a body on DELETE, which ureq only sends when told to.
            "DELETE" => agent().delete(url).force_send_body(),
            _ => agent().post(url),
        };
        let res = request.header("Authorization", &auth).send_json(body).map_err(|e| e.to_string())?;
        check(res.status().as_u16())
    }

    /// Shuffle and repeat live on Spotify's side; `repeat` is "off", "context" or "track".
    pub fn set_mode(&self, device: &str, shuffle: bool, repeat: &str) -> Result<(), String> {
        let auth = format!("Bearer {}", self.token()?);
        for query in [format!("shuffle?state={shuffle}"), format!("repeat?state={repeat}")] {
            let res = agent()
                .put(format!("https://api.spotify.com/v1/me/player/{query}&device_id={device}"))
                .header("Authorization", &auth)
                .send_empty()
                .map_err(|e| e.to_string())?;
            check(res.status().as_u16())?;
        }
        Ok(())
    }

    pub fn play(&self, device: &str, uris: &[String], at: usize, position_ms: u64) -> Result<(), String> {
        let auth = format!("Bearer {}", self.token()?);
        let res = agent()
            .put(format!("https://api.spotify.com/v1/me/player/play?device_id={device}"))
            .header("Authorization", &auth)
            .send_json(json!({ "uris": uris, "offset": { "position": at }, "position_ms": position_ms }))
            .map_err(|e| e.to_string())?;
        check(res.status().as_u16())
    }
}

impl Api {
    /// Plays a playlist as Spotify orders it, for its own mixes whose tracks apps may not list.
    pub fn play_context(&self, device: &str, uri: &str) -> Result<(), String> {
        let path = format!("/me/player/play?device_id={device}");
        self.send("PUT", &path, json!({ "context_uri": uri }))
    }

    /// Adds to Spotify's own queue, without touching what is playing.
    pub fn add_to_spotify_queue(&self, device: &str, uri: &str) -> Result<(), String> {
        let auth = format!("Bearer {}", self.token()?);
        let res = agent()
            .post(format!("https://api.spotify.com/v1/me/player/queue?uri={uri}&device_id={device}"))
            .header("Authorization", &auth)
            .send_empty()
            .map_err(|e| e.to_string())?;
        check(res.status().as_u16())
    }
}

/// Name and cover of a public playlist, from Spotify's embed service. The Web API refuses
/// to describe the mixes it makes for a listener; this still does.
pub fn embed_card(id: &str) -> Option<List> {
    let url = format!("https://open.spotify.com/oembed?url=https://open.spotify.com/playlist/{id}");
    let v: Value = agent().get(url).call().ok()?.body_mut().read_json().ok()?;
    Some(List {
        owner: MADE_BY_SPOTIFY.into(),
        id: id.into(),
        name: v["title"].as_str()?.into(),
        info: "Made by Spotify".into(),
        art_url: v["thumbnail_url"].as_str().unwrap_or_default().into(),
        ..Default::default()
    })
}

pub const MADE_BY_SPOTIFY: &str = "spotify";

fn check(status: u16) -> Result<(), String> {
    match status {
        200..=299 => Ok(()),
        401 => Err("Session expired. Log out and connect again.".into()),
        403 => Err("Spotify refused (403). Log out and connect again to grant new permissions.".into()),
        429 => Err("Spotify rate limit reached. Try again shortly.".into()),
        s => Err(format!("Spotify returned HTTP {s}.")),
    }
}

/// `Ok(None)` means the request was not ours (wrong state) and is ignored.
fn parse_callback(query: &str, state: &str) -> Result<Option<String>, String> {
    let get = |key: &str| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    if get("state").as_deref() != Some(state) {
        return Ok(None);
    }
    if let Some(error) = get("error") {
        return Err(format!("Login refused: {error}"));
    }
    Ok(get("code"))
}

pub fn song(v: &Value) -> Option<Song> {
    let uri = v["uri"].as_str()?;
    if !uri.starts_with("spotify:track:") {
        return None;
    }
    let people: Vec<Artist> = v["artists"]
        .as_array()?
        .iter()
        .filter_map(|a| Some(Artist { name: a["name"].as_str()?.into(), id: a["id"].as_str().unwrap_or_default().into() }))
        .collect();
    let artists: Vec<&str> = people.iter().map(|a| a.name.as_str()).collect();
    Some(Song {
        title: v["name"].as_str().unwrap_or_default().into(),
        artist: artists.join(", "),
        album: v["album"]["name"].as_str().unwrap_or_default().into(),
        ms: v["duration_ms"].as_u64().unwrap_or(0),
        uri: uri.into(),
        art_url: smallest_useful(&v["album"]["images"]),
        album_id: v["album"]["id"].as_str().unwrap_or_default().into(),
        artist_id: v["artists"][0]["id"].as_str().unwrap_or_default().into(),
        artists: people,
    })
}

/// Images come largest first; take the middle size (about 300px) when there is one.
fn smallest_useful(images: &Value) -> String {
    let all = images.as_array().map(Vec::as_slice).unwrap_or_default();
    let pick = all.get(1).or_else(|| all.first());
    pick.and_then(|i| i["url"].as_str()).unwrap_or_default().into()
}

/// Pulls tracks out of saved-tracks, history, search and playlist responses.
pub fn songs(items: &Value) -> Vec<Song> {
    let Some(items) = items.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|i| {
            let inner = [&i["item"], &i["track"]].into_iter().find(|v| v.is_object());
            song(inner.unwrap_or(i))
        })
        .collect()
}

pub fn lists(items: &Value) -> Vec<List> {
    let Some(items) = items.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|p| {
            Some(List {
                kind: Kind::Playlist,
                owner: p["owner"]["id"].as_str().unwrap_or_default().into(),
                collaborative: p["collaborative"].as_bool().unwrap_or(false),
                id: p["id"].as_str()?.into(),
                name: p["name"].as_str().unwrap_or_default().into(),
                info: format!("by {}", p["owner"]["display_name"].as_str().unwrap_or("Spotify")),
                art_url: smallest_useful(&p["images"]),
            })
        })
        .collect()
}

/// Albums, from search, an artist page or the saved list (which wraps each in "album").
pub fn albums(items: &[Value]) -> Vec<List> {
    items
        .iter()
        .filter_map(|i| {
            let a = if i["album"].is_object() { &i["album"] } else { i };
            let year = a["release_date"].as_str().unwrap_or_default().get(..4).unwrap_or_default();
            let by = a["artists"][0]["name"].as_str().unwrap_or_default();
            Some(List {
                kind: Kind::Album,
                id: a["id"].as_str()?.into(),
                name: a["name"].as_str().unwrap_or_default().into(),
                info: if year.is_empty() { by.into() } else { format!("{by} · {year}") },
                art_url: smallest_useful(&a["images"]),
                ..Default::default()
            })
        })
        .collect()
}

pub fn artists(items: &[Value]) -> Vec<List> {
    items
        .iter()
        .filter_map(|a| {
            Some(List {
                kind: Kind::Artist,
                id: a["id"].as_str()?.into(),
                name: a["name"].as_str().unwrap_or_default().into(),
                info: "Artist".into(),
                art_url: smallest_useful(&a["images"]),
                ..Default::default()
            })
        })
        .collect()
}

/// Playlist IDs the listening history was played from, newest first, without repeats.
pub fn recent_playlist_ids(items: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for item in items.as_array().into_iter().flatten() {
        let uri = item["context"]["uri"].as_str().unwrap_or_default();
        if let Some(id) = uri.strip_prefix("spotify:playlist:") {
            if !ids.iter().any(|seen| seen == id) {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// Keeps the first appearance of each track.
pub fn unique(songs: Vec<Song>) -> Vec<Song> {
    let mut seen = std::collections::HashSet::new();
    songs.into_iter().filter(|s| seen.insert(s.uri.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(name: &str) -> Value {
        json!({ "name": name, "uri": format!("spotify:track:{name}"), "duration_ms": 1000,
                "artists": [{ "name": "A" }, { "name": "B" }],
                "album": { "name": "Al", "images": [{ "url": "big" }, { "url": "mid" }] } })
    }

    #[test]
    fn reads_every_list_shape() {
        let items = json!([{ "track": track("a") }, { "item": track("b") }, track("c"), { "item": null }]);
        let out = songs(&items);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].artist, "A, B");
        assert_eq!(out[1].art_url, "mid");
    }

    #[test]
    fn history_gives_each_playlist_and_track_once() {
        let from = |id: &str| json!({ "context": { "uri": format!("spotify:playlist:{id}") }, "track": track("a") });
        let items = json!([from("x"), { "context": null }, from("y"), from("x")]);
        assert_eq!(recent_playlist_ids(&items), ["x", "y"]);
        assert_eq!(unique(songs(&items)).len(), 1);
    }

    #[test]
    fn callback_needs_matching_state() {
        assert_eq!(parse_callback("code=x&state=evil", "good"), Ok(None));
        assert_eq!(parse_callback("code=x&state=good", "good"), Ok(Some("x".into())));
        assert!(parse_callback("error=access_denied&state=good", "good").is_err());
    }
}
