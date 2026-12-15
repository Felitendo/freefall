//! xdg-desktop-portal rules for Wayland, pure so they are tested on any OS.
//! The D-Bus calls are in `portal_dbus` (Linux only).
//!
//! - ScreenCast: full screen is a monitor source; Private mode a window
//!   source, so the compositor streams that one window and nothing else.
//!   The user picks the source in the compositor's dialog.
//! - RemoteDesktop (drive mode): keyboard and pointer, in the same session
//!   as the screencast so absolute pointer positions map to the stream.
//! - GlobalShortcuts: the stop shortcut (see `monitor`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use freefall_client_core::privacy::{TargetBinding, WindowInfo};

pub const DESTINATION: &str = "org.freedesktop.portal.Desktop";
pub const OBJECT: &str = "/org/freedesktop/portal/desktop";

/// The desktop file's name: what portal dialogs and settings call the app.
pub const APP_ID: &str = "freefall";

/// `persist_mode`: the user's answer holds until they revoke it.
pub const PERSIST_UNTIL_REVOKED: u32 = 2;

/// ScreenCast source types.
pub const SOURCE_MONITOR: u32 = 1;
pub const SOURCE_WINDOW: u32 = 2;
/// RemoteDesktop device types.
pub const DEVICE_KEYBOARD: u32 = 1;
pub const DEVICE_POINTER: u32 = 2;
/// ScreenCast cursor mode: drawn into the frames (so the model sees it).
pub const CURSOR_EMBEDDED: u32 = 2;

pub fn source_type(private: bool) -> u32 {
    if private { SOURCE_WINDOW } else { SOURCE_MONITOR }
}

/// Which remembered answer a session uses. Private mode has none: the user
/// picks the window every time.
pub fn grant_kind(private: bool, remote: bool) -> Option<&'static str> {
    match (private, remote) {
        (true, _) => None,
        (false, true) => Some("drive"),
        (false, false) => Some("screen"),
    }
}

/// Restore tokens the portal gave, one per kind of session, in a file only
/// the user reads. A lost or stale one only means the dialog shows again.
#[derive(Debug, Default, PartialEq)]
pub struct Grants {
    path: Option<PathBuf>,
    tokens: BTreeMap<String, String>,
}

pub fn grants_path() -> Option<PathBuf> {
    Some(crate::state_dir()?.join("portal-tokens"))
}

/// Throw every remembered answer away: the desktop asks again next time.
pub fn forget_grants() {
    if let Some(p) = grants_path() {
        let _ = std::fs::remove_file(p);
    }
}

impl Grants {
    pub fn load(path: Option<PathBuf>) -> Grants {
        let text = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let tokens = text
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(k, t)| (k.to_string(), t.to_string()))
            .collect();
        Grants { path, tokens }
    }

    pub fn get(&self, kind: &str) -> Option<&str> {
        self.tokens.get(kind).map(String::as_str)
    }

    pub fn set(&mut self, kind: &str, token: Option<String>) {
        match token.filter(|t| !t.is_empty() && !t.contains(char::is_whitespace)) {
            Some(t) => self.tokens.insert(kind.into(), t),
            None => self.tokens.remove(kind),
        };
        let text: String = self.tokens.iter().map(|(k, t)| format!("{k} {t}\n")).collect();
        if let Some(p) = &self.path {
            let _ = crate::write_private(p, &text);
        }
    }
}

/// The Request object a portal call will answer on: the sender's unique
/// name without ':' and with '.' as '_', then the handle token.
pub fn request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("{OBJECT}/request/{sender}/{token}")
}

/// Request.Response codes.
pub fn response(code: u32) -> Result<(), String> {
    match code {
        0 => Ok(()),
        1 => Err("the user cancelled the portal dialog".into()),
        _ => Err("the portal request failed".into()),
    }
}

/// One PipeWire stream the portal started.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stream {
    pub node: u32,
    /// Position in the compositor's logical space (monitor sources).
    pub position: Option<[i32; 2]>,
    pub size: Option<[i32; 2]>,
    pub source_type: Option<u32>,
}

impl Stream {
    /// `[x, y, w, h]` in logical points, from the stream properties (or the
    /// frame size when the compositor gives none).
    pub fn bounds(&self, frame: Option<[u32; 2]>) -> Option<[f64; 4]> {
        let [x, y] = self.position.unwrap_or([0, 0]);
        let [w, h] = match (self.size, frame) {
            (Some(s), _) => s,
            (None, Some(f)) => [f[0] as i32, f[1] as i32],
            (None, None) => return None,
        };
        (w > 0 && h > 0).then_some([x as f64, y as f64, w as f64, h as f64])
    }
}

/// The window list a Wayland session can offer: in Private mode the one
/// window the user picked for the target, filling the stream. Wayland does
/// not say which process owns that window; the binding is the user's pick.
pub fn private_window(stream: &Stream, target: TargetBinding, frame: Option<[u32; 2]>) -> Vec<WindowInfo> {
    match (stream.source_type, stream.bounds(frame)) {
        (Some(SOURCE_WINDOW), Some(b)) => vec![WindowInfo {
            owner: target,
            rect: [0.0, 0.0, b[2], b[3]],
            on_screen: true,
        }],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_answers_survive_a_restart_and_windows_have_none() {
        let dir = std::env::temp_dir().join(format!("freefall-grants-{}", std::process::id()));
        let path = Some(dir.join("portal-tokens"));
        let mut g = Grants::load(path.clone());
        assert_eq!(g.get("drive"), None);
        g.set("drive", Some("t-1".into()));
        g.set("screen", Some("t-2".into()));
        assert_eq!(Grants::load(path.clone()).get("drive"), Some("t-1"));
        g.set("drive", None);
        g.set("screen", Some("bad token".into()));
        assert_eq!(Grants::load(path).tokens.len(), 0);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(grant_kind(true, false), None);
        assert_eq!(grant_kind(false, true), Some("drive"));
    }

    #[test]
    fn paths_codes_and_streams() {
        assert_eq!(
            request_path(":1.42", "ff_1"),
            "/org/freedesktop/portal/desktop/request/1_42/ff_1"
        );
        assert!(response(0).is_ok());
        assert!(response(1).unwrap_err().contains("cancelled"));
        assert!(response(2).is_err());
        assert_eq!(source_type(true), SOURCE_WINDOW);
        let monitor = Stream {
            node: 40,
            position: Some([1920, 0]),
            size: Some([2560, 1440]),
            source_type: Some(SOURCE_MONITOR),
        };
        assert_eq!(monitor.bounds(None), Some([1920.0, 0.0, 2560.0, 1440.0]));
        let t = TargetBinding { pid: 5, start_time: 6 };
        assert!(
            private_window(&monitor, t, None).is_empty(),
            "a monitor stream is never a Private-mode window"
        );
        let window = Stream {
            node: 41,
            position: None,
            size: None,
            source_type: Some(SOURCE_WINDOW),
        };
        assert_eq!(window.bounds(None), None);
        let w = private_window(&window, t, Some([800, 600]));
        assert_eq!(
            w,
            vec![WindowInfo {
                owner: t,
                rect: [0.0, 0.0, 800.0, 600.0],
                on_screen: true
            }]
        );
    }
}
