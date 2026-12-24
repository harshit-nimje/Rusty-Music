//! Lyrics come from LRCLIB (free, no key) and are cached; the user's own .lrc files win.
//! Supports line timing `[mm:ss.xx]` and word timing `<mm:ss.xx>`.
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: u64,
    pub end: u64,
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

fn read(text: &str) -> Lyrics {
    let lines = parse(text);
    let plain = if lines.is_empty() { text.trim().to_string() } else { String::new() };
    Lyrics { lines, plain }
}

/// The closest match by length (within 5 s), preferring one with timing.
fn pick(results: &Value, secs: u64) -> Option<String> {
    let close = |r: &&Value| r["duration"].as_f64().is_some_and(|d| (d - secs as f64).abs() <= 5.0);
    let found = |key: &str| {
        results
            .as_array()?
            .iter()
            .filter(close)
            .find_map(|r| r[key].as_str().filter(|t| !t.is_empty()).map(String::from))
    };
    found("syncedLyrics").or_else(|| found("plainLyrics"))
}

fn search(artist: &str, title: &str) -> Result<Value, String> {
    let url = url::Url::parse_with_params("https://lrclib.net/api/search", &[("artist_name", artist), ("track_name", title)])
        .map_err(|e| e.to_string())?;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(12))).build().into();
    let mut res = agent
        .get(url.as_str())
        .header("User-Agent", "Rusty Music (https://github.com/harshit-nimje/Rusty-Music)")
        .call()
        .map_err(|e| e.to_string())?;
    res.body_mut().read_json().map_err(|e| e.to_string())
}

/// Blocking: call off the UI thread.
pub fn load(artist: &str, title: &str, ms: u64) -> Result<Lyrics, String> {
    let path = folder().join(file_name(artist, title));
    if let Ok(text) = std::fs::read_to_string(&path) {
        return Ok(read(&text));
    }
    let first = artist.split(", ").next().unwrap_or(artist);
    let mut text = pick(&search(first, title)?, ms / 1000);
    // "Song - Remastered 2011" is listed as "Song".
    if let (None, Some((short, _))) = (&text, title.split_once(" - ")) {
        text = pick(&search(first, short)?, ms / 1000);
    }
    let Some(text) = text else { return Ok(Lyrics::default()) };
    let _ = std::fs::create_dir_all(folder());
    let _ = std::fs::write(path, &text);
    Ok(read(&text))
}

fn time(tag: &str) -> Option<u64> {
    let (min, sec) = tag.split_once(':')?;
    let (min, sec): (u64, f64) = (min.parse().ok()?, sec.parse().ok()?);
    (0.0..60.0).contains(&sec).then(|| min.saturating_mul(60_000) + (sec * 1000.0) as u64)
}

/// Words with their own start times, or `None` for plain line timing.
fn timed_words(body: &str, line_start: u64) -> Option<Vec<(u64, String)>> {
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
            out.push((at, text.trim().to_string()));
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
    let mut lines = Vec::new();
    for (i, (start, body)) in raw.iter().enumerate() {
        let next = raw.get(i + 1).map_or(start + 5000, |(n, _)| *n);
        // Without word tags, share the line's time out by word length.
        let starts = timed_words(body, *start).unwrap_or_else(|| {
            let words: Vec<&str> = body.split_whitespace().collect();
            let total: u64 = words.iter().map(|w| w.chars().count() as u64).sum();
            let span = next.saturating_sub(*start).min(8000);
            let mut used = 0;
            words
                .iter()
                .map(|w| {
                    let at = start + span * used / total.max(1);
                    used += w.chars().count() as u64;
                    (at, w.to_string())
                })
                .collect()
        });
        let words: Vec<Word> = starts
            .iter()
            .enumerate()
            .map(|(j, (at, word))| Word {
                text: word.clone(),
                start: *at,
                end: starts.get(j + 1).map_or(next.min(at + 1500), |(n, _)| *n).max(at + 1),
            })
            .collect();
        if !words.is_empty() {
            lines.push(Line { start: *start, words });
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_word_and_line_timing() {
        let lines = parse("[ar:x]\n[00:10.00]<00:10.00>one <00:11.00>two\n[00:12.00]abc def\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].words[1], Word { text: "two".into(), start: 11_000, end: 12_000 });
        assert_eq!(lines[1].words[1].start, 14_500);
        assert!(parse("junk\n[bad]x").is_empty());
    }

    #[test]
    fn picks_timed_lyrics_of_the_right_length() {
        let v = serde_json::json!([
            { "duration": 90.0, "syncedLyrics": "wrong" },
            { "duration": 200.0, "plainLyrics": "plain", "syncedLyrics": null },
            { "duration": 202.0, "syncedLyrics": "[00:01.00]hi" }
        ]);
        assert_eq!(pick(&v, 201).as_deref(), Some("[00:01.00]hi"));
        assert_eq!(pick(&v, 500), None);
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        assert_eq!(file_name("a/..", "b\\c"), "a_.. - b_c.lrc");
    }
}
