//! Freefall for the Linux desktop: the window, the tray icon, the status bar
//! and the keys to talk and to stop, around the client's engine.
//!
//! One copy per session: a second start brings the first one's window back.
//! `--tray` starts without a window (for the autostart).

mod brain;
mod config;
mod controls;
mod desktop;
mod hud;
mod i18n;
mod icons;
mod keys;
mod steps;
mod strings_de;
mod ui;
mod view;

use std::sync::Arc;
use std::time::{Duration, Instant};

use freefall_client_core::protocol::Mode;
use freefall_linux::RunningApp;
use freefall_linux::engine::Engine;
use rune::{App, AppSpec, Tx};

use config::Config;
use ui::{Host, Item, Pane, Question, Ui};

/// Rune's own flags: they draw a picture, with no desktop and no threads.
const HEADLESS: [&str; 8] = [
    "--snap",
    "--tree",
    "--script",
    "--video",
    "--list-scenes",
    "--out",
    "--trace",
    "--strip",
];

const LOGO: &[u8] = include_bytes!("../data/freefall.svg");

/// The same made-up state for every picture.
fn scene_base() -> Ui {
    let cfg = Config {
        provider: "Claude".into(),
        language: "en".into(),
        ..Config::default()
    };
    let mut s = Ui::new(cfg, None);
    s.brain = brain::State::Ready { url: String::new() };
    s.plans = Some([("claude-code".to_string(), "ready".to_string())].into());
    s.stored = ["Anthropic"].into();
    s.speech = vec!["parakeet:v3".into()];
    s.keys = desktop::Keys {
        talk: Some("Ctrl+Alt+Space".into()),
        stop: Some("Ctrl+Alt+Esc".into()),
    };
    s.takeover = true;
    s.apps = vec![
        RunningApp {
            pid: 11,
            name: "Dolphin".into(),
        },
        RunningApp {
            pid: 12,
            name: "Kate".into(),
        },
    ];
    s
}

fn conversation(s: &mut Ui) {
    let step = |what: &str, done, error: Option<&str>| Item::Step {
        what: what.into(),
        done,
        error: error.map(Into::into),
    };
    s.cfg.mode = Mode::Background;
    s.app = Some(s.apps[1].clone());
    s.items = vec![
        Item::You("Write a short note about the meeting on Friday and save it".into()),
        Item::Said("I start a new document.".into()),
        step(steps::describe("press ctrl+n").unwrap_or_default().as_str(), true, None),
        step(
            steps::describe("type \"Meeting on Friday\"")
                .unwrap_or_default()
                .as_str(),
            true,
            None,
        ),
        step(
            steps::describe("press #4").unwrap_or_default().as_str(),
            true,
            Some(&steps::reason("stale_target")),
        ),
        step(
            steps::describe("press ctrl+s").unwrap_or_default().as_str(),
            false,
            None,
        ),
    ];
    s.active = ["1".to_string()].into();
}

type Scene = (&'static str, fn(&mut Ui));

const SCENES: &[Scene] = &[
    ("welcome", |_| {}),
    ("demo", |s| s.cfg.provider = "Demo".into()),
    ("working", conversation),
    ("question", |s| {
        conversation(s);
        let until = Instant::now() + Duration::from_secs(42);
        s.question = Some(Question {
            id: "q".into(),
            summary: "Send the mail to Anna".into(),
            until,
        });
    }),
    ("consent", |s| {
        s.cfg.mode = Mode::Drive;
        s.consent = true;
    }),
    ("listening", |s| {
        s.talking = true;
        s.level.set(0.7);
    }),
    ("push-to-talk", |s| {
        s.pane = Pane::Voice;
        s.cfg.hold_to_talk = true;
    }),
    ("error", |s| {
        s.error = Some("The brain did not start: no such model".into())
    }),
    ("model", |s| s.pane = Pane::Model),
    ("key", |s| {
        s.pane = Pane::Model;
        s.cfg.provider = "Anthropic".into();
        s.model = rune::TextEdit::new(s.cfg.model());
    }),
    ("signed-out", |s| {
        s.pane = Pane::Model;
        s.cfg.provider = "ChatGPT".into();
        s.model = rune::TextEdit::new(s.cfg.model());
    }),
    ("full-access", |s| {
        s.cfg.mode = Mode::Drive;
        s.cfg.full_access = true;
    }),
    ("microphone", |s| {
        s.pane = Pane::Voice;
        s.cfg.mic_boost = 20.0;
        s.testing = true;
        s.level.set(0.7);
    }),
    ("voice", |s| {
        s.pane = Pane::Voice;
        s.speech.clear();
        s.download = Some(("parakeet:v3".into(), 0.42));
    }),
    ("control", |s| s.pane = Pane::Control),
    ("no-takeover", |s| {
        s.pane = Pane::Control;
        s.cfg.takeover = false;
    }),
    ("memory", |s| {
        s.pane = Pane::Memory;
        s.memory = Some(brain::Memory {
            facts: vec![
                "Writes mail in Thunderbird".into(),
                "Prefers Firefox over Chromium".into(),
            ],
            tasks: vec!["open the mail".into()],
        });
    }),
];

fn setup(s: &mut Ui, waker: rune::Waker) {
    let cache = rune::ImageCache::new(waker);
    let logo = cache.svg(LOGO, 24.0, 2.0);
    let _ = logo.wait(); // a few milliseconds, and the first frame has it
    s.logo = Some(logo);
    s.images = Some(cache);
}

/// With the tray icon, closing the window only puts it away.
fn on_close(s: &mut Ui, tx: &mut Tx) {
    s.open = None;
    s.test_mic(false);
    if !s.tray {
        tx.quit();
    }
}

/// `--hud LOOK`: the status bar as a window's content, for pictures.
fn hud_picture(look: &str, args: Vec<String>) {
    let look = match look {
        "ask" => hud::Look::Ask {
            summary: "Send the mail to Anna".into(),
            seconds: 42,
        },
        "busy" => hud::Look::Busy {
            title: i18n::t("Working").into(),
            detail: Some("Ctrl+S".into()),
        },
        "done" => hud::Look::Done {
            text: "The note is saved as Friday.txt in your documents.".into(),
            good: true,
            under: None,
        },
        "explained" => hud::Look::Done {
            text: "The offer is cheaper in the first year, but the price goes up by a third after that. Over two years you pay about 40 euros more than now. You can also only cancel it once a year, three months ahead, so put the date in your calendar if you take it. The speed is the same in both.".into(),
            good: true,
            under: Some("Compared the two offers.".into()),
        },
        _ => hud::Look::Listening,
    };
    let init = || hud::Hud {
        look: hud::Look::Listening,
        level: hud::Meter::default(),
        talking: true,
        hold: false,
        app: None,
    };
    let spec = AppSpec::<hud::Hud> {
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        ..AppSpec::new("Freefall", hud::SIZE, init, hud::view)
    };
    App::new(spec)
        .args(args)
        .init(move || {
            let level = hud::Meter::default();
            level.set(0.7);
            hud::Hud {
                look,
                level,
                talking: true,
                hold: false,
                app: None,
            }
        })
        .run();
}

fn main() {
    rune::set_app_id(freefall_linux::portal::APP_ID);
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let in_tray = args.iter().any(|a| a == "--tray");
    args.retain(|a| a != "--tray");
    if let Some(i) = args.iter().position(|a| a == "--hud") {
        let look = args.get(i + 1).cloned().unwrap_or_default();
        args.drain(i..(i + 2).min(args.len()));
        return hud_picture(&look, args);
    }

    let spec = AppSpec::<Ui> {
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        min_size: Some((680.0, 480.0)),
        scenes: SCENES,
        setup: Some(setup),
        ..AppSpec::new("Freefall", (820.0, 620.0), || Ui::new(Config::load(), None), view::view)
    };
    if args.iter().any(|a| HEADLESS.contains(&a.as_str())) {
        return App::new(spec).args(args).init(scene_base).run();
    }
    if !rune::single_instance("ai.freefall.Freefall") {
        return;
    }

    let mut app = App::new(spec)
        .args(args)
        .on_close(on_close)
        .keep_running()
        .release_gpu_when_closed();
    if in_tray {
        app = app.windowless();
    }
    let handle = app.handle();
    let meter = hud::Meter::default();
    let state = hud::Hud {
        look: hud::Look::Listening,
        level: meter.clone(),
        talking: false,
        hold: false,
        app: Some(handle.clone()),
    };
    let bar = app.overlay(hud::spec(), state);

    let on_event = handle.clone();
    let engine = Engine::start(Arc::new(move |e| on_event.update(move |s, _| s.event(e))));
    let on_state = handle.clone();
    let brain = brain::Brain::start(move |state| on_state.update(move |s, _| s.brain_changed(state)));
    let host = Host {
        app: handle.clone(),
        engine,
        brain: brain.clone(),
        hud: bar,
    };
    let tray = desktop::tray(handle.clone());
    let has_tray = tray.is_some();
    app = app.init(move || {
        let mut s = Ui::new(Config::load(), Some(host));
        s.level = meter;
        s.tray = has_tray;
        s.takeover = freefall_linux::evdev::available();
        s.begin();
        s
    });
    desktop::bind_keys(handle);
    app.run();
    drop(tray);
    brain.halt();
}
