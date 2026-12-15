//! The desktop around the window: the tray icon and the keys that work
//! from any app.

use freefall_linux::monitor::STOP_SHORTCUT_ID;
use freefall_linux::portal_dbus::{Shortcut, bind_shortcuts};
use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::i18n::t;
use crate::ui::Ui;

const TALK: &str = "freefall-talk";

/// The keys the desktop bound: what to press to talk and to stop.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Keys {
    pub talk: Option<String>,
    pub stop: Option<String>,
}

/// Bind them in the background: the desktop may ask the user first.
pub fn bind_keys(app: AppHandle<Ui>) {
    std::thread::spawn(move || {
        let wanted = [
            Shortcut {
                id: TALK,
                description: t("Talk to Freefall (on and off)"),
                trigger: "CTRL+ALT+space",
            },
            Shortcut {
                id: STOP_SHORTCUT_ID,
                description: t("Stop Freefall (everything it is doing)"),
                trigger: "CTRL+ALT+Escape",
            },
        ];
        let on = app.clone();
        let bound = bind_shortcuts(&wanted, move |id, pressed| {
            match (id, pressed) {
                (TALK, true) => on.update_urgent(|s, _| s.talk_pressed()),
                (TALK, false) => on.update_urgent(|s, _| s.talk_released()),
                (STOP_SHORTCUT_ID, true) => on.update_urgent(|s, _| s.stop()),
                _ => {}
            }
            true
        });
        let keys = bound.map(|list| {
            let find = |id: &str| {
                list.iter()
                    .find(|(i, k)| i == id && !k.trim().is_empty())
                    .map(|(_, k)| k.clone())
            };
            Keys {
                talk: find(TALK),
                stop: find(STOP_SHORTCUT_ID),
            }
        });
        app.update(move |s, _| s.keys_bound(keys.unwrap_or_default()));
    });
}

/// The orange drop, for trays that do not find the icon by its name.
fn picture() -> TrayIcon {
    const N: u32 = 44;
    let mut px = vec![0u8; (N * N * 4) as usize];
    for y in 0..N {
        for x in 0..N {
            // A circle with its top left corner pulled out.
            let (dx, dy) = (x as f32 - 24.0, y as f32 - 24.0);
            let round = (dx * dx + dy * dy).sqrt();
            let corner = if dx < 0.0 && dy < 0.0 {
                round.min(dx.abs().max(dy.abs()) * 1.12)
            } else {
                round
            };
            let alpha = (17.5 - corner).clamp(0.0, 1.0);
            let i = ((y * N + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[255, 106, 53, (alpha * 255.0) as u8]);
        }
    }
    TrayIcon::rgba(N, N, px)
}

pub fn tray(app: AppHandle<Ui>) -> Option<Tray> {
    let menu = vec![
        TrayItem::action("open", t("Open Freefall")),
        TrayItem::action("stop", t("Stop")),
        TrayItem::Separator,
        TrayItem::action("quit", t("Quit")),
    ];
    let spec = TraySpec::new("freefall", "Freefall", picture())
        .icon_name("freefall")
        .tooltip("Freefall")
        .menu(menu);
    let made = Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token: Some(token) } => app.activate(token),
        TrayEvent::Activate { .. } => app.open(),
        TrayEvent::Menu(id) => match id.as_str() {
            "open" => app.open(),
            "stop" => app.update(|s, _| s.stop()),
            "quit" => app.quit(),
            _ => {}
        },
        _ => {}
    });
    made.inspect_err(|e| eprintln!("freefall: no tray icon: {e}")).ok()
}
