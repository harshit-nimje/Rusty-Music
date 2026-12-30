# Rusty Music

A light desktop player for Spotify Premium, with a native Rust interface.
Unofficial hobby project. Not affiliated with or endorsed by Spotify.

## Get it (Windows 10/11, 64-bit)

Open **Actions → Windows build → latest run** and download `Rusty-Music-windows-x64`.
Unzip and run `RustyMusic.exe`. There is no installer.

- Audio uses the Microsoft WebView2 runtime, which Windows 11 and most Windows 10 machines already have.
- The exe is unsigned, so SmartScreen may warn you: **More info → Run anyway**.

## First run

1. Create an app at <https://developer.spotify.com/dashboard> with redirect URI
   `http://127.0.0.1:8888/callback`, ticking **Web API** and **Web Playback SDK**.
2. Paste its Client ID into Rusty Music and approve in your browser.

`RustyMusic.exe --demo` opens the interface with made-up data.

### Lyrics

Looked up in this order, then cached:

1. Your own `Artist - Title.lrc` file in `%LOCALAPPDATA%\Rusty Music\lyrics`.
2. [AMLL TTML Database](https://github.com/amll-dev/amll-ttml-db) (CC0): hand-timed words, matched by Spotify track ID.
3. [LRCLIB](https://lrclib.net): word-timed where someone has made it, otherwise line-timed.

Word times are never estimated. A line without them lights up as a whole, and many songs have only line timing.
Click a line to jump there.

The background aura takes its colour from the cover (black and white covers turn the theme monochrome), moves
according to the artist's genre and keeps time with your PC's sound output (all apps, processed locally, never
saved). Turn it off on the About page.

Artist names open artist pages, fetched fresh each time. Spotify's own mixes show on Home when Spotify reports
them; they open as a page with Play and Shuffle, but their track lists are not available to apps.

Editing the queue never interrupts the current song. The change takes effect when it ends or you skip.

Drag a song row or cover onto the queue button to add it; drag rows to reorder the queue or your own playlists.
Playlist editing needs new permissions, so log out and connect once after updating.

Stats shows Spotify's own top songs and artists for the last 4 weeks, 6 months or year.
**In Rusty Music** counts what you play in this app: minutes listened, plays and your top songs
and artists, kept in `%LOCALAPPDATA%\Rusty Music\stats.json`.

Search covers songs, artists, albums and playlists. Right-click a song to like it or jump to its artist
or album. Right-click a playlist or album (or use its ⋯) to play, shuffle or queue all of it. The mini player button on the
now playing bar opens a small always-on-top window with synced lyrics. Covers are cached on disk, up to 300 MB.
**Library** holds playlists, saved albums and followed artists. With Autoplay on (About page), the
last song in your queue is followed by more from the same artist and your favourites. The clock button on the
now playing sheet is a sleep timer. Restarting brings back your last queue, paused.

Keys: `Space` play/pause, `Ctrl+K` search, `Esc` close now playing, `Alt+←` back, `Ctrl+←/→` previous/next,
`←/→` seek 5 s, `Ctrl+↑/↓` volume, `M` mute, `Ctrl+L` like, `Ctrl+S` shuffle, `Ctrl+R` repeat.

## Know before you use it

- Spotify's [developer policy](https://developer.spotify.com/policy) restricts apps that replicate
  its core experience, and its branding rules restrict look-alike names. Spotify may revoke access.
- The native UI is Rust ([Slint](https://slint.dev)). Audio runs in a hidden page using the official SDK.
- The Client ID and refresh token are kept in Windows Credential Manager.
- Liking, saving and following need new permissions: log out and connect once after updating.
- Limits: 2000 liked songs or playlist tracks, 30 song results, 50 followed artists.

## Licences

Code: MIT. Slint is used under its royalty-free licence (attribution is on the About page).
Fonts: Manrope and Bricolage Grotesque, SIL Open Font License (see `assets/fonts`).
