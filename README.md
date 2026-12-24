# Rustify

A light desktop player for Spotify Premium, with a native Rust interface.
Unofficial hobby project. Not affiliated with or endorsed by Spotify.

## Get it (Windows 10/11, 64-bit)

Open **Actions → Windows build → latest run** and download `Rustify-windows-x64`.
Unzip and run `Rustify.exe`. There is no installer.

- Audio uses the Microsoft WebView2 runtime, which Windows 11 and most Windows 10 machines already have.
- The exe is unsigned, so SmartScreen may warn you: **More info → Run anyway**.

## First run

1. Create an app at <https://developer.spotify.com/dashboard> with redirect URI
   `http://127.0.0.1:8888/callback`, ticking **Web API** and **Web Playback SDK**.
2. Paste its Client ID into Rustify and approve in your browser.

`Rustify.exe --demo` opens the interface with made-up data.

### Lyrics

Spotify's public API has no lyrics, so the lyrics page reads your own `.lrc` files (line or word
timing). Press **Lyrics**, then **Open lyrics folder**, and name the file as the page shows.

Keys: `Space` play/pause, `Ctrl+K` search, `Esc` close now playing.

## Know before you use it

- Spotify's [developer policy](https://developer.spotify.com/policy) restricts apps that replicate
  its core experience, and its branding rules restrict look-alike names. Spotify may revoke access.
- The native UI is Rust ([Slint](https://slint.dev)). Audio runs in a hidden page using the official SDK.
- The Client ID and refresh token are kept in Windows Credential Manager.
- Limits for now: first 200 liked songs, first 50 tracks of your own playlists, 10 search results.

## Licences

Code: MIT. Slint is used under its royalty-free licence (attribution is on the About page).
Fonts: Manrope and Bricolage Grotesque, SIL Open Font License (see `assets/fonts`).
