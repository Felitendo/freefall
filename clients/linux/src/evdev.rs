//! The user's hand on the real keyboard and mouse, for Wayland: a client can
//! not see global input there, but the kernel's event devices show it to a
//! user in the `input` group. Input the agent posts goes through the
//! compositor and never shows up here, so everything seen is the user's.
//!
//! Only what kind of event it was is kept (a key, Escape, a click, a move):
//! which key was pressed is dropped at once, never stored, sent or logged.
//!
//! The decoding is pure and tested on any OS; the reader is Linux only.

use freefall_client_core::safety::{UserEvent, UserEventKind};

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const KEY_ESC: u16 = 1;
const BTN_MOUSE: std::ops::RangeInclusive<u16> = 0x110..=0x117;
/// Touch and tool contacts: the moves that follow tell the story.
const BTN_TOUCH: std::ops::RangeInclusive<u16> = 0x140..=0x14f;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;

/// One `struct input_event` on a 64-bit kernel.
pub const EVENT_BYTES: usize = 24;

/// Turns one device's raw events into user events.
#[derive(Debug, Default)]
pub struct Decoder {
    moved: bool,
}

impl Decoder {
    pub fn feed(&mut self, raw: &[u8; EVENT_BYTES], t: f64) -> Option<UserEvent> {
        let kind = u16::from_ne_bytes([raw[16], raw[17]]);
        let code = u16::from_ne_bytes([raw[18], raw[19]]);
        let value = i32::from_ne_bytes([raw[20], raw[21], raw[22], raw[23]]);
        let what = match (kind, code, value) {
            (EV_KEY, c, _) if BTN_TOUCH.contains(&c) => return None,
            (EV_KEY, c, 1) if BTN_MOUSE.contains(&c) => UserEventKind::MouseDown,
            (EV_KEY, c, 0) if BTN_MOUSE.contains(&c) => UserEventKind::MouseUp,
            (EV_KEY, c, 1) => UserEventKind::KeyDown { escape: c == KEY_ESC },
            (EV_KEY, _, 0) => UserEventKind::KeyUp,
            (EV_REL, REL_WHEEL | REL_HWHEEL, _) => UserEventKind::Scroll,
            (EV_REL, REL_X | REL_Y, _) | (EV_ABS, ABS_X | ABS_Y, _) => {
                self.moved = true;
                return None;
            }
            // One report is one move, whatever axes it changed.
            (EV_SYN, 0, _) if std::mem::take(&mut self.moved) => UserEventKind::MouseMove,
            _ => return None,
        };
        Some(UserEvent { kind: what, tag: 0, t })
    }
}

/// Is bit `n` set in a sysfs capability mask ("3 0 0 fffffffffffffffe", most
/// significant word first)?
pub fn has_bit(mask: &str, n: usize) -> bool {
    mask.split_whitespace()
        .rev()
        .nth(n / 64)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (n % 64) & 1 == 1)
}

/// A keyboard (has Escape), a mouse or a touchpad, by its key capabilities.
pub fn is_user_input(key_mask: &str) -> bool {
    has_bit(key_mask, KEY_ESC as usize) || has_bit(key_mask, 0x110) || has_bit(key_mask, 0x14a)
}

#[cfg(target_os = "linux")]
pub use reader::{available, start};

#[cfg(target_os = "linux")]
mod reader {
    use std::collections::HashMap;
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::Weak;
    use std::sync::mpsc::Sender;
    use std::time::{Duration, Instant};

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    use super::*;
    use crate::monitor::Signal;

    const RESCAN: Duration = Duration::from_secs(3);

    /// Open the input devices that are new since the last call.
    fn scan(open: &mut HashMap<String, (File, Decoder)>) -> Result<(), String> {
        let list = std::fs::read_dir("/sys/class/input").map_err(|e| e.to_string())?;
        let mut error = None;
        for entry in list.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with("event") || open.contains_key(&name) {
                continue;
            }
            let mask = std::fs::read_to_string(entry.path().join("device/capabilities/key")).unwrap_or_default();
            if !is_user_input(&mask) {
                continue;
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
                .open(format!("/dev/input/{name}"));
            match file {
                Ok(f) => {
                    open.insert(name, (f, Decoder::default()));
                }
                Err(e) => error = Some(format!("/dev/input/{name}: {e}")),
            }
        }
        match error {
            Some(e) if open.is_empty() => Err(e),
            _ if open.is_empty() => Err("no keyboard or mouse found".into()),
            _ => Ok(()),
        }
    }

    /// Whether [`start`] would work for this user.
    pub fn available() -> bool {
        scan(&mut HashMap::new()).is_ok()
    }

    /// Watch until `alive` is dropped. Fails when the devices can not be read
    /// (the user is not in the `input` group).
    pub fn start(tx: Sender<Signal>, alive: Weak<()>) -> Result<(), String> {
        let mut devices = HashMap::new();
        scan(&mut devices)?;
        std::thread::Builder::new()
            .name("freefall-user-input".into())
            .spawn(move || watch(devices, tx, alive))
            .map_err(|e| format!("input thread: {e}"))?;
        Ok(())
    }

    fn watch(mut devices: HashMap<String, (File, Decoder)>, tx: Sender<Signal>, alive: Weak<()>) {
        let start = Instant::now();
        let mut scanned = start;
        while alive.strong_count() > 0 {
            if scanned.elapsed() > RESCAN {
                scanned = Instant::now();
                if scan(&mut devices).is_err() {
                    return; // nothing left to watch: the session takes it as a stop
                }
            }
            let mut fds: Vec<PollFd> = devices.values().map(|(f, _)| PollFd::new(f, PollFlags::IN)).collect();
            let wait = Timespec {
                tv_sec: 0,
                tv_nsec: 200_000_000,
            };
            if poll(&mut fds, Some(&wait)).is_err() {
                continue; // interrupted by a signal
            }
            drop(fds);
            let t = start.elapsed().as_secs_f64();
            let mut gone = Vec::new();
            for (name, (file, decoder)) in &mut devices {
                let mut buf = [0u8; EVENT_BYTES * 64];
                loop {
                    match file.read(&mut buf) {
                        Ok(n) if n >= EVENT_BYTES => {
                            for raw in buf[..n].chunks_exact(EVENT_BYTES) {
                                let raw = raw.try_into().expect("chunk size");
                                if let Some(e) = decoder.feed(raw, t)
                                    && tx.send(Signal::User(e)).is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        _ => {
                            gone.push(name.clone()); // unplugged
                            break;
                        }
                    }
                }
            }
            for name in gone {
                devices.remove(&name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(kind: u16, code: u16, value: i32) -> [u8; EVENT_BYTES] {
        let mut b = [0u8; EVENT_BYTES];
        b[16..18].copy_from_slice(&kind.to_ne_bytes());
        b[18..20].copy_from_slice(&code.to_ne_bytes());
        b[20..24].copy_from_slice(&value.to_ne_bytes());
        b
    }

    #[test]
    fn decodes_keys_buttons_and_one_move_per_report() {
        let mut d = Decoder::default();
        let mut kind = |k, c, v| d.feed(&raw(k, c, v), 1.0).map(|e| e.kind);
        assert_eq!(kind(1, 1, 1), Some(UserEventKind::KeyDown { escape: true }));
        assert_eq!(kind(1, 30, 1), Some(UserEventKind::KeyDown { escape: false }));
        assert_eq!(kind(1, 30, 2), None, "auto repeat is not a new press");
        assert_eq!(kind(1, 30, 0), Some(UserEventKind::KeyUp));
        assert_eq!(kind(1, 0x110, 1), Some(UserEventKind::MouseDown));
        assert_eq!(kind(1, 0x14a, 1), None);
        assert_eq!(kind(2, 8, -1), Some(UserEventKind::Scroll));
        assert_eq!(kind(2, 0, 3), None);
        assert_eq!(kind(2, 1, 3), None);
        assert_eq!(kind(0, 0, 0), Some(UserEventKind::MouseMove));
        assert_eq!(kind(0, 0, 0), None);
    }

    #[test]
    fn picks_keyboards_mice_and_touchpads() {
        assert!(has_bit("3 0 0 fffffffffffffffe", 1));
        assert!(!has_bit("3 0 0 fffffffffffffffe", 0));
        assert!(is_user_input("ff0000 0 0 0 0"), "a mouse");
        assert!(is_user_input("e520 10000 0 0 0 0"), "a touchpad");
        assert!(!is_user_input("10000000000000 0"), "a power button");
        assert!(!is_user_input(""));
    }
}
