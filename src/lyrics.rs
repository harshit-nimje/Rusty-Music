//! Lyrics, best timing first: the user's own .lrc file, the AMLL TTML database (hand-timed words,
//! looked up by Spotify track ID), then LRCLIB (word-timed Lyricsfile or line-timed LRC).
//! Word times are never guessed: a line without them lights up as a whole.
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: u64,
    /// A space follows; syllables of one word have none.
    pub space: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub start: u64,
    pub words: Vec<Word>,
}

pub fn folder() -> PathBuf {
    crate::store::data_dir().join("lyrics")
}

pub fn file_name(artist: &str, title: &str) -> String {
    let clean: String = format!("{artist} - {title}")
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    format!("{clean}.lrc")
}

/// Timed lines when there are any, otherwise plain text.
#[derive(Debug, Default, PartialEq)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub plain: String,
}

impl Lyrics {
    /// True when at least one line has its own word times.
    pub fn word_timed(&self) -> bool {
        self.lines.iter().any(|l| l.words.iter().any(|w| w.start != l.start))
    }
}

fn read(text: &str) -> Lyrics {
    let lines = parse(text);
    let plain = if lines.is_empty() { text.trim().to_string() } else { String::new() };
    Lyrics { lines, plain }
}

/// The closest match by length (within 5 s): word timing, then line timing, then plain text.
fn pick(results: &Value, secs: u64) -> Option<Lyrics> {
    let close = |r: &&Value| r["duration"].as_f64().is_some_and(|d| (d - secs as f64).abs() <= 5.0);
    let list: Vec<&Value> = results.as_array()?.iter().filter(close).collect();
    let words = list.iter().filter_map(|r| r["lyricsfile"].as_str()).map(lyricsfile).find(Lyrics::word_timed);
    let text = |key: &str| list.iter().find_map(|r| r[key].as_str().filter(|t| !t.is_empty()));
    words.or_else(|| text("syncedLyrics").or_else(|| text("plainLyrics")).map(read))
}

fn fetch(url: &str) -> Result<Option<String>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut res = agent
        .get(url)
        .header("User-Agent", "Rusty Music (https://github.com/harshit-nimje/Rusty-Music)")
        .call()
        .map_err(|e| e.to_string())?;
    match res.status().as_u16() {
        200 => res.body_mut().read_to_string().map(Some).map_err(|e| e.to_string()),
        404 => Ok(None),
        status => Err(format!("HTTP {status}")),
    }
}

fn search(artist: &str, title: &str) -> Result<Value, String> {
    let url = url::Url::parse_with_params("https://lrclib.net/api/search", &[("artist_name", artist), ("track_name", title)])
        .map_err(|e| e.to_string())?;
    let body = fetch(url.as_str())?.ok_or("not found")?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

fn lrclib(artist: &str, title: &str, secs: u64) -> Result<Option<Lyrics>, String> {
    let found = pick(&search(artist, title)?, secs);
    // "Song - Remastered 2011" is listed as "Song".
    match (found, title.split_once(" - ")) {
        (None, Some((short, _))) => Ok(pick(&search(artist, short)?, secs)),
        (found, _) => Ok(found),
    }
}

/// Hand-timed lyrics filed under the Spotify track ID, when the community has made them.
fn amll(uri: &str) -> Result<Option<String>, String> {
    let Some(id) = uri.strip_prefix("spotify:track:").filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric())) else {
        return Ok(None);
    };
    fetch(&format!("https://raw.githubusercontent.com/amll-dev/amll-ttml-db/main/spotify-lyrics/{id}.ttml"))
}

/// Blocking: call off the UI thread.
pub fn load(uri: &str, artist: &str, title: &str, ms: u64) -> Result<Lyrics, String> {
    let name = file_name(artist, title);
    if let Ok(text) = std::fs::read_to_string(folder().join(&name)) {
        return Ok(read(&text));
    }
    // Downloads are kept apart from the user's own files, so better timing can replace them later.
    let cache = folder().join("cache");
    let stem = name.trim_end_matches(".lrc");
    for (ext, parse) in [("ttml", ttml as fn(&str) -> Lyrics), ("yaml", lyricsfile)] {
        if let Ok(text) = std::fs::read_to_string(cache.join(format!("{stem}.{ext}"))) {
            return Ok(parse(&text));
        }
    }
    let keep = |ext: &str, text: &str| {
        let _ = std::fs::create_dir_all(&cache);
        let _ = std::fs::write(cache.join(format!("{stem}.{ext}")), text);
    };
    let timed = amll(uri);
    if let Ok(Some(text)) = &timed {
        let found = ttml(text);
        if !found.lines.is_empty() {
            keep("ttml", text);
            return Ok(found);
        }
    }
    let first = artist.split(", ").next().unwrap_or(artist);
    let Some(found) = lrclib(first, title, ms / 1000)? else { return Ok(Lyrics::default()) };
    // Line timing is only kept once the word-timed source has really said it has nothing.
    if !found.lines.is_empty() && (found.word_timed() || timed.is_ok()) {
        keep("yaml", &to_lyricsfile(&found));
    }
    Ok(found)
}

/// Word-timed lines in the Lyricsfile YAML layout, which LRCLIB serves.
fn lyricsfile(text: &str) -> Lyrics {
    let Ok(v) = serde_yaml_ng::from_str::<Value>(text) else { return Lyrics::default() };
    let lines = v["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let start = l["start_ms"].as_u64()?;
            let mut words: Vec<Word> = l["words"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| {
                    let raw = w["text"].as_str()?;
                    let text = raw.trim();
                    (!text.is_empty()).then(|| Word {
                        text: text.into(),
                        start: w["start_ms"].as_u64().unwrap_or(start),
                        space: raw.ends_with(char::is_whitespace),
                    })
                })
                .collect();
            if words.is_empty() {
                words = untimed(l["text"].as_str()?, start);
            }
            (!words.is_empty()).then_some(Line { start, words })
        })
        .collect();
    let plain = v["plain"].as_str().unwrap_or_default().trim().to_string();
    let found = Lyrics { lines, plain: String::new() };
    if found.lines.is_empty() {
        Lyrics { plain, ..found }
    } else {
        found
    }
}

fn to_lyricsfile(found: &Lyrics) -> String {
    let lines: Vec<Value> = found
        .lines
        .iter()
        .map(|l| {
            let words: Vec<Value> = l
                .words
                .iter()
                .map(|w| serde_json::json!({ "text": if w.space { format!("{} ", w.text) } else { w.text.clone() }, "start_ms": w.start }))
                .collect();
            serde_json::json!({ "start_ms": l.start, "words": words })
        })
        .collect();
    // JSON is valid YAML.
    serde_json::json!({ "version": "1.0", "lines": lines }).to_string()
}

/// `01:02.345`, `02.345` or `1:01:02.345`.
fn stamp(text: &str) -> Option<u64> {
    let mut seconds = 0.0f64;
    for part in text.trim_end_matches('s').split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
    (0.0..36_000.0).contains(&seconds).then(|| (seconds * 1000.0).round() as u64)
}

/// Apple-style TTML: a `<p>` per line, a timed `<span>` per word or syllable.
/// Translations, romanisations and backing vocals carry a `role` and are left out.
fn ttml(text: &str) -> Lyrics {
    let Ok(doc) = roxmltree::Document::parse(text) else { return Lyrics::default() };
    let mut lines = Vec::new();
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        let Some(start) = p.attribute("begin").and_then(stamp) else { continue };
        let mut words: Vec<Word> = Vec::new();
        for child in p.children() {
            if child.is_text() {
                let gap = child.text().unwrap_or_default();
                if let Some(last) = words.last_mut() {
                    last.space |= gap.starts_with(char::is_whitespace);
                }
                continue;
            }
            if child.attributes().any(|a| a.name() == "role") {
                continue;
            }
            let (Some(at), Some(raw)) = (child.attribute("begin").and_then(stamp), child.text()) else { continue };
            if raw.starts_with(char::is_whitespace) {
                if let Some(last) = words.last_mut() {
                    last.space = true;
                }
            }
            if !raw.trim().is_empty() {
                words.push(Word { text: raw.trim().into(), start: at, space: raw.ends_with(char::is_whitespace) });
            }
        }
        if words.is_empty() {
            let whole: String = p.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
            words = untimed(&whole, start);
        }
        if !words.is_empty() {
            lines.push(Line { start, words });
        }
    }
    lines.sort_by_key(|l| l.start);
    Lyrics { lines, plain: String::new() }
}

/// The words of a line that has no times of its own: all light up with the line.
fn untimed(body: &str, start: u64) -> Vec<Word> {
    body.split_whitespace().map(|w| Word { text: w.into(), start, space: true }).collect()
}

fn time(tag: &str) -> Option<u64> {
    let (min, sec) = tag.split_once(':')?;
    let (min, sec): (u64, f64) = (min.parse().ok()?, sec.parse().ok()?);
    (0.0..60.0).contains(&sec).then(|| min.saturating_mul(60_000) + (sec * 1000.0) as u64)
}

/// Words with their own start times, or `None` for plain line timing.
fn timed_words(body: &str, line_start: u64) -> Option<Vec<Word>> {
    if !body.contains('<') {
        return None;
    }
    let mut at = line_start;
    let mut out = Vec::new();
    for (i, piece) in body.split('<').enumerate() {
        let text = match piece.split_once('>') {
            Some((tag, rest)) if i > 0 => {
                at = time(tag)?;
                rest
            }
            _ => piece,
        };
        if !text.trim().is_empty() {
            out.push(Word { text: text.trim().to_string(), start: at, space: true });
        }
    }
    Some(out)
}

pub fn parse(text: &str) -> Vec<Line> {
    let mut raw: Vec<(u64, String)> = Vec::new();
    for line in text.lines() {
        let Some((tag, body)) = line.trim().strip_prefix('[').and_then(|l| l.split_once(']')) else {
            continue;
        };
        if let Some(start) = time(tag) {
            raw.push((start, body.trim().to_string()));
        }
    }
    raw.sort_by_key(|(start, _)| *start);
    raw.iter()
        .filter_map(|(start, body)| {
            let words = timed_words(body, *start).unwrap_or_else(|| untimed(body, *start));
            (!words.is_empty()).then_some(Line { start: *start, words })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_word_timing_and_never_guesses_it() {
        let lines = parse("[ar:x]\n[00:10.00]<00:10.00>one <00:11.00>two\n[00:12.00]abc def\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].words[1], Word { text: "two".into(), start: 11_000, space: true });
        assert!(lines[1].words.iter().all(|w| w.start == 12_000));
        assert!(parse("junk\n[bad]x").is_empty());
    }

    #[test]
    fn reads_ttml_syllables_and_skips_translations() {
        let found = ttml(concat!(
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>"#,
            r#"<p begin="00:01.000"><span begin="00:01.000">hel</span><span begin="00:01.500">lo</span> "#,
            r#"<span begin="1:02.250">you</span><span ttm:role="x-translation">hola</span></p></div></body></tt>"#
        ));
        let words = &found.lines[0].words;
        assert_eq!(words.len(), 3);
        assert_eq!((words[0].space, words[1].space, words[2].start), (false, true, 62_250));
        assert!(found.word_timed());
    }

    #[test]
    fn a_lyricsfile_survives_the_round_trip() {
        let found = lyricsfile("version: '1.0'\nlines:\n  - text: 'a b'\n    start_ms: 5\n    words:\n      - {text: 'a ', start_ms: 5}\n      - {text: b, start_ms: 900}\n");
        assert!(found.word_timed());
        assert_eq!(lyricsfile(&to_lyricsfile(&found)), found);
    }

    #[test]
    fn picks_word_timing_then_line_timing_of_the_right_length() {
        let v = serde_json::json!([
            { "duration": 90.0, "syncedLyrics": "[00:01.00]wrong" },
            { "duration": 200.0, "plainLyrics": "plain", "syncedLyrics": null },
            { "duration": 202.0, "syncedLyrics": "[00:01.00]hi" }
        ]);
        assert_eq!(pick(&v, 201).unwrap().lines[0].words[0].text, "hi");
        assert_eq!(pick(&v, 500), None);
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        assert_eq!(file_name("a/..", "b\\c"), "a_.. - b_c.lrc");
    }
}
