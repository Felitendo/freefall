//! The microphone: PCM16, 24 kHz, mono, as the brain wants
//! it, from PipeWire's own recorder (`pw-record`). It records only between
//! [`Mic::start`] and the drop, so the microphone is off the rest of the time.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

pub const RATE: u32 = 24_000;
/// 40 ms of sound.
const CHUNK: usize = RATE as usize * 2 / 25;

pub struct Mic {
    child: Child,
    pub chunks: Receiver<Vec<u8>>,
}

impl Mic {
    pub fn start() -> Result<Mic, String> {
        let rate = RATE.to_string();
        let mut child = Command::new("pw-record")
            .args(["--rate", &rate, "--channels", "1", "--format", "s16"])
            .args(["--latency", "20ms", "--media-role", "Communication", "--raw", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start pw-record (PipeWire): {e}"))?;
        let mut out = child.stdout.take().ok_or("pw-record has no output")?;
        let (tx, chunks) = channel();
        std::thread::Builder::new()
            .name("freefall-mic".into())
            .spawn(move || {
                let mut buf = vec![0u8; CHUNK];
                while out.read_exact(&mut buf).is_ok() && tx.send(buf.clone()).is_ok() {}
            })
            .map_err(|e| format!("mic thread: {e}"))?;
        Ok(Mic { child, chunks })
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How loud a chunk is, 0 to 1, on a scale that looks right in a meter:
/// -50 dB is silence, -10 dB is loud speech.
pub fn level(pcm: &[u8]) -> f32 {
    ((db(pcm) + 50.0) / 40.0).clamp(0.0, 1.0)
}

/// How loud a chunk is, in dB below the loudest there is.
pub fn db(pcm: &[u8]) -> f32 {
    let mut sum = 0f64;
    let mut n = 0u32;
    for s in pcm.chunks_exact(2) {
        let v = i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0;
        sum += v * v;
        n += 1;
    }
    if n == 0 || sum == 0.0 {
        return -120.0;
    }
    (10.0 * (sum / n as f64).log10()) as f32
}

/// Make a chunk `gain` times as loud, cut off at the loudest there is.
pub fn amplify(pcm: &mut [u8], gain: f32) {
    if gain == 1.0 {
        return;
    }
    for s in pcm.chunks_exact_mut(2) {
        let v = i16::from_le_bytes([s[0], s[1]]) as f32 * gain;
        s.copy_from_slice(&(v as i16).to_le_bytes()); // `as` stops at the limits
    }
}

/// Seconds of sound in `bytes`.
pub fn seconds(bytes: usize) -> f32 {
    bytes as f32 / (RATE * 2) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_meter_goes_from_silence_to_loud() {
        let tone = |a: i16| {
            [a, -a]
                .repeat(100)
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect::<Vec<u8>>()
        };
        assert_eq!(level(&[]), 0.0);
        assert_eq!(level(&tone(0)), 0.0);
        assert!(level(&tone(40)) < 0.05);
        let speech = level(&tone(1600));
        assert!(speech > 0.4 && speech < 0.8, "{speech}");
        assert_eq!(level(&tone(30000)), 1.0);
        assert_eq!(seconds(48_000), 1.0);
        let mut quiet = tone(100);
        amplify(&mut quiet, 20.0);
        assert_eq!(quiet, tone(2000));
        amplify(&mut quiet, 100.0);
        assert_eq!(level(&quiet), 1.0, "cut off, not wrapped around");
    }
}
