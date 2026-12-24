//! Lyrics come from the user's own .lrc files; Spotify's public API has none.
//! Supports line timing `[mm:ss.xx]` and word timing `<mm:ss.xx>`.
use std::path::PathBuf;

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
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Rustify").join("lyrics")
}

pub fn file_name(artist: &str, title: &str) -> String {
    let clean: String = format!("{artist} - {title}")
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    format!("{clean}.lrc")
}

pub fn load(artist: &str, title: &str) -> Vec<Line> {
    std::fs::read_to_string(folder().join(file_name(artist, title)))
        .map(|text| parse(&text))
        .unwrap_or_default()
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
    fn file_names_cannot_leave_the_folder() {
        assert_eq!(file_name("a/..", "b\\c"), "a_.. - b_c.lrc");
    }
}
