//! The play order belongs to the app, because Spotify's own queue cannot be reordered or trimmed.
use crate::api::Song;

#[derive(Default)]
pub struct Queue {
    order: Vec<Song>,
    at: usize,
    /// How many songs right after `at` were added by hand.
    queued: usize,
    /// The order before shuffling, to restore.
    unshuffled: Vec<Song>,
    /// How far into `order` the list last handed to Spotify reaches.
    sent: usize,
    /// The URIs in that list.
    handed: Vec<String>,
}

impl Queue {
    pub fn start(&mut self, songs: Vec<Song>, at: usize, shuffle: bool) {
        *self = Queue { at: at.min(songs.len().saturating_sub(1)), order: songs, ..Default::default() };
        self.shuffle(shuffle);
    }

    pub fn current(&self) -> Option<&Song> {
        self.order.get(self.at)
    }

    pub fn upcoming(&self) -> &[Song] {
        self.order.get(self.at + 1..).unwrap_or_default()
    }

    /// Follows the player. False means it is playing something this queue does not hold.
    pub fn follow(&mut self, song: &Song) -> bool {
        // Spotify may swap in another release of a track, so names count as a match too.
        let same = |s: &Song| s.uri == song.uri || (s.title == song.title && s.artist == song.artist);
        if self.current().is_some_and(same) {
            return true;
        }
        let found = self.upcoming().iter().position(same).map(|i| self.at + 1 + i);
        let Some(at) = found.or_else(|| self.order.iter().position(same)) else { return false };
        self.queued = if at > self.at { self.queued.saturating_sub(at - self.at) } else { 0 };
        self.at = at;
        true
    }

    /// `next` puts it first in line, otherwise after what was already added.
    pub fn add(&mut self, song: Song, next: bool) {
        if self.order.is_empty() {
            self.order.push(song);
            return;
        }
        let to = self.at + 1 + if next { 0 } else { self.queued };
        self.order.insert(to.min(self.order.len()), song);
        self.queued += 1;
    }

    /// Adds a whole list, keeping its order.
    pub fn add_all(&mut self, mut songs: Vec<Song>, next: bool) {
        if next {
            songs.reverse();
        }
        for song in songs {
            self.add(song, next);
        }
    }

    pub fn move_upcoming(&mut self, from: usize, to: usize) -> bool {
        let len = self.upcoming().len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let song = self.order.remove(self.at + 1 + from);
        self.order.insert(self.at + 1 + to, song);
        true
    }

    pub fn remove_upcoming(&mut self, index: usize) {
        if index < self.upcoming().len() {
            self.order.remove(self.at + 1 + index);
            if index < self.queued {
                self.queued -= 1;
            }
        }
    }

    pub fn shuffle(&mut self, on: bool) {
        let from = self.at + 1 + self.queued;
        if from >= self.order.len() {
            return;
        }
        if on {
            self.unshuffled = self.order.clone();
            for i in (from + 1..self.order.len()).rev() {
                let mut bytes = [0u8; 4];
                let _ = getrandom::fill(&mut bytes);
                self.order.swap(i, from + u32::from_le_bytes(bytes) as usize % (i - from + 1));
            }
        } else if !self.unshuffled.is_empty() {
            let rank = |s: &Song| self.unshuffled.iter().position(|o| o.uri == s.uri).unwrap_or(0);
            let mut tail = self.order.split_off(from);
            tail.sort_by_key(rank);
            self.order.append(&mut tail);
        }
    }

    pub fn step(&mut self, by: isize, wrap: bool) -> Option<Song> {
        let len = self.order.len() as isize;
        let mut to = self.at as isize + by;
        if wrap && len > 0 {
            to = to.rem_euclid(len);
        }
        if to < 0 || to >= len {
            return None;
        }
        self.queued = self.queued.saturating_sub(1);
        self.at = to as usize;
        self.current().cloned()
    }

    /// Appends songs that are not already queued. Returns how many were new.
    pub fn extend(&mut self, songs: Vec<Song>) -> usize {
        let before = self.order.len();
        for song in songs {
            if !self.order.iter().any(|s| s.uri == song.uri) {
                self.order.push(song);
            }
        }
        self.order.len() - before
    }

    /// Spotify only holds a slice of the queue; true once playback reaches the end of it.
    pub fn needs_refill(&self) -> bool {
        self.at + 1 >= self.sent && self.sent > 0 && self.sent < self.order.len()
    }

    /// Everything needed to carry on after a restart.
    pub fn snapshot(&self) -> (&[Song], usize) {
        (&self.order, self.at)
    }

    /// Up to 100 tracks around the current one, and where it sits among them.
    pub fn window(&mut self) -> (Vec<String>, usize) {
        let start = self.at.saturating_sub(20);
        self.sent = (start + 100).min(self.order.len());
        self.handed = self.order.iter().skip(start).take(100).map(|s| s.uri.clone()).collect();
        (self.handed.clone(), self.at - start)
    }

    /// Was this in the list Spotify was last given?
    pub fn handed(&self, uri: &str) -> bool {
        self.handed.iter().any(|u| u == uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(n: &str) -> Song {
        Song { title: n.into(), uri: n.into(), ..Default::default() }
    }

    fn names(q: &Queue) -> Vec<&str> {
        q.upcoming().iter().map(|s| s.uri.as_str()).collect()
    }

    #[test]
    fn add_move_remove_and_follow() {
        let mut q = Queue::default();
        q.start(["a", "b", "c"].map(song).to_vec(), 0, false);
        q.add(song("x"), false);
        q.add(song("y"), false);
        q.add(song("z"), true);
        assert_eq!(names(&q), ["z", "x", "y", "b", "c"]);
        assert!(q.move_upcoming(0, 2));
        q.remove_upcoming(0);
        assert_eq!(names(&q), ["y", "z", "b", "c"]);
        assert!(q.follow(&song("z")));
        assert_eq!(names(&q), ["b", "c"]);
        assert!(!q.follow(&song("elsewhere")));
    }

    #[test]
    fn refills_past_the_window_and_extends_without_repeats() {
        let mut q = Queue::default();
        q.start((0..150).map(|i| song(&i.to_string())).collect(), 0, false);
        q.window();
        assert!(!q.needs_refill());
        q.step(99, false);
        assert!(q.needs_refill());
        q.window();
        assert!(!q.needs_refill());
        assert_eq!(q.extend(vec![song("3"), song("new"), song("new")]), 1);
    }

    #[test]
    fn adds_a_whole_list_in_order() {
        let mut q = Queue::default();
        q.start(["a", "b"].map(song).to_vec(), 0, false);
        q.add_all(["x", "y"].map(song).to_vec(), false);
        q.add_all(["n", "m"].map(song).to_vec(), true);
        assert_eq!(names(&q), ["n", "m", "x", "y", "b"]);
    }

    #[test]
    fn unshuffle_restores_the_order() {
        let mut q = Queue::default();
        q.start(["a", "b", "c", "d", "e"].map(song).to_vec(), 0, true);
        q.shuffle(false);
        assert_eq!(names(&q), ["b", "c", "d", "e"]);
    }
}
