//! Where an utterance starts and ends in an open microphone, by loudness
//! against the room, like `src/freefall/audio/vad.py`. The room is the
//! quietest part of the last seconds, also while somebody speaks, so a fan
//! that starts does not count as speech for long.

use std::collections::VecDeque;

use crate::mic;

/// Above the room by this much, and never below `MIN_DB`.
const MARGIN_DB: f32 = 12.0;
const MIN_DB: f32 = -45.0;
/// Before the room is known.
const ROOM_DB: f32 = -60.0;
const ROOM_S: f32 = 4.0;
/// Loud for this long opens an utterance: a key or a click is shorter.
const START_S: f32 = 0.11;
/// Kept from before it opened: the first sound is often soft.
const BEFORE_S: f32 = 0.4;
/// Silence that ends it: long enough to take a breath.
const PAUSE_S: f32 = 0.9;
/// Less loud sound than this is a knock. "Stop!" has only 0.28 s of it.
const MIN_LOUD_S: f32 = 0.15;
/// The brain takes two minutes at most.
pub const MAX_S: f32 = 100.0;

#[derive(Debug, PartialEq)]
pub enum Heard {
    Start,
    /// The whole utterance, with a little before and after it.
    End(Vec<u8>),
    /// It was only a noise.
    Nothing,
}

#[derive(Default)]
pub struct Vad {
    /// The loudness of the last chunks, with their length.
    room: VecDeque<(f32, f32)>,
    before: VecDeque<Vec<u8>>,
    /// The open utterance; none while nobody speaks.
    pcm: Option<Vec<u8>>,
    loud_s: f32,
    quiet_s: f32,
}

impl Vad {
    pub fn speaking(&self) -> bool {
        self.pcm.is_some()
    }

    /// Forget what is being said.
    pub fn drop_utterance(&mut self) {
        self.pcm = None;
        self.loud_s = 0.0;
        self.before.clear();
    }

    /// The loudness that only every tenth chunk of the last seconds is under.
    fn room_db(&self) -> f32 {
        if self.room.iter().map(|(_, s)| s).sum::<f32>() < 1.0 {
            return ROOM_DB;
        }
        let mut all: Vec<f32> = self.room.iter().map(|(db, _)| *db).collect();
        all.sort_by(f32::total_cmp);
        all[all.len() / 10]
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Option<Heard> {
        let (db, s) = (mic::db(chunk), mic::seconds(chunk.len()));
        let loud = db > MIN_DB.max(self.room_db() + MARGIN_DB);
        self.room.push_back((db, s));
        while self.room.iter().map(|(_, s)| s).sum::<f32>() > ROOM_S {
            self.room.pop_front();
        }
        let Some(pcm) = self.pcm.as_mut() else {
            self.before.push_back(chunk.to_vec());
            while mic::seconds(self.before.iter().map(Vec::len).sum()) > BEFORE_S {
                self.before.pop_front();
            }
            self.loud_s = if loud { self.loud_s + s } else { 0.0 };
            if self.loud_s < START_S {
                return None;
            }
            self.quiet_s = 0.0;
            self.pcm = Some(self.before.drain(..).flatten().collect());
            return Some(Heard::Start);
        };
        pcm.extend_from_slice(chunk);
        if loud {
            self.loud_s += s;
            self.quiet_s = 0.0;
        } else {
            self.quiet_s += s;
        }
        if self.quiet_s < PAUSE_S && mic::seconds(pcm.len()) < MAX_S {
            return None;
        }
        let pcm = self.pcm.take()?;
        let loud_s = std::mem::take(&mut self.loud_s);
        Some(if loud_s < MIN_LOUD_S {
            Heard::Nothing
        } else {
            Heard::End(pcm)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of a tone at `amplitude`, through the detector.
    fn feed(v: &mut Vad, seconds: f32, amplitude: i16) -> Vec<Heard> {
        let chunk: Vec<u8> = [amplitude, -amplitude]
            .repeat(480)
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        (0..(seconds / 0.04).round() as usize)
            .filter_map(|_| v.feed(&chunk))
            .collect()
    }

    /// One second of speech with the gaps words have.
    fn speak(v: &mut Vad) -> Vec<Heard> {
        let mut out = Vec::new();
        for _ in 0..4 {
            out.extend(feed(v, 0.2, 3000));
            out.extend(feed(v, 0.08, 30));
        }
        out
    }

    fn length(h: &[Heard]) -> f32 {
        match h {
            [Heard::End(pcm)] => mic::seconds(pcm.len()),
            other => panic!("{} events", other.len()),
        }
    }

    #[test]
    fn a_pause_ends_a_sentence_and_the_next_one_starts_anew() {
        let mut v = Vad::default();
        assert!(feed(&mut v, 3.0, 20).is_empty());
        for _ in 0..3 {
            assert_eq!(speak(&mut v), [Heard::Start]);
            assert!(feed(&mut v, 0.6, 20).is_empty() && v.speaking(), "a breath");
            assert!(speak(&mut v).is_empty());
            let s = length(&feed(&mut v, 2.0, 20));
            assert!(s > 3.0 && s < 4.2, "{s}");
            assert!(!v.speaking());
        }
    }

    #[test]
    fn clicks_and_knocks_are_no_sentence() {
        let mut v = Vad::default();
        feed(&mut v, 2.0, 20);
        assert!(feed(&mut v, 0.08, 9000).is_empty());
        assert!(feed(&mut v, 1.0, 20).is_empty());
        assert_eq!(feed(&mut v, 0.12, 9000), [Heard::Start]);
        assert_eq!(feed(&mut v, 1.2, 20), [Heard::Nothing]);
        feed(&mut v, 0.2, 9000);
        assert!(length(&feed(&mut v, 1.2, 20)) > 1.0, "a short word counts");
    }

    #[test]
    fn a_steady_noise_becomes_the_room() {
        let mut v = Vad::default();
        feed(&mut v, 3.0, 20);
        assert_eq!(feed(&mut v, 0.4, 800), [Heard::Start]);
        let mut rest = feed(&mut v, 12.0, 800);
        assert!(rest.len() <= 1 && !v.speaking());
        rest = speak(&mut v);
        assert!(rest.is_empty(), "as quiet as the fan");
        for _ in 0..4 {
            feed(&mut v, 0.2, 9000);
            feed(&mut v, 0.08, 800);
        }
        assert!(v.speaking(), "above the fan it hears again");
    }

    #[test]
    fn a_stop_forgets_the_sentence() {
        let mut v = Vad::default();
        feed(&mut v, 2.0, 20);
        speak(&mut v);
        v.drop_utterance();
        assert!(feed(&mut v, 2.0, 20).is_empty());
    }
}
