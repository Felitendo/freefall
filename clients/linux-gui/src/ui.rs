//! The window's state, what its buttons do, and what the engine reports.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use freefall_client_core::protocol::Mode;
use freefall_client_core::session::Step;
use freefall_linux::RunningApp;
use freefall_linux::engine::{Cmd, Engine, Event, Settings};
use rune::{AppHandle, OverlayHandle, TextEdit};

use crate::brain::{self, Brain};
use crate::config::{Config, PROVIDERS};
use crate::desktop::Keys;
use crate::hud::{Hud, Look, Meter};
use crate::i18n::{t, tf};
use crate::{keys, steps};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pane {
    #[default]
    Chat,
    Model,
    Voice,
    Control,
    Memory,
}

impl Pane {
    pub const ALL: [Pane; 5] = [Pane::Chat, Pane::Model, Pane::Voice, Pane::Control, Pane::Memory];

    pub fn title(self) -> &'static str {
        match self {
            Pane::Chat => t("Tasks"),
            Pane::Model => t("Model"),
            Pane::Voice => t("Voice"),
            Pane::Control => t("Control"),
            Pane::Memory => t("Memory"),
        }
    }
}

/// One entry of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    You(String),
    Said(String),
    /// What it did. `error` is None while it runs and when it worked.
    Step {
        what: String,
        done: bool,
        error: Option<String>,
    },
    Note(String),
    Problem(String),
}

/// A question only the user may answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub id: String,
    pub summary: String,
    pub until: Instant,
}

impl Question {
    pub fn seconds(&self) -> u64 {
        self.until
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            .ceil() as u64
    }
}

/// A desktop may report a held shortcut again and again. A press this soon
/// after the last one, without letting go, is the same press.
const REPEAT: Duration = Duration::from_secs(1);
/// How long the status bar shows a finished task.
const LINGER: Duration = Duration::from_secs(7);
const LINGER_MAX: Duration = Duration::from_secs(45);

/// Time to notice a text and read it without hurry.
fn reading_time(text: &str) -> Duration {
    Duration::from_secs_f32(2.5 + text.chars().count() as f32 / 13.0).min(LINGER_MAX)
}
const KEEP_ITEMS: usize = 300;

/// The running app around the state: none in pictures and tests.
#[derive(Clone)]
pub struct Host {
    pub app: AppHandle<Ui>,
    pub engine: Engine,
    pub brain: Brain,
    pub hud: OverlayHandle<Hud>,
}

pub struct Ui {
    pub cfg: Config,
    pub pane: Pane,
    /// The select that is open.
    pub open: Option<&'static str>,
    pub ask: TextEdit,
    pub model: TextEdit,
    pub key: TextEdit,
    pub items: Vec<Item>,
    /// The brain's one-word state.
    pub label: String,
    /// Tasks it works on, and whether a request is on its way to it.
    pub active: BTreeSet<String>,
    pub asked: bool,
    pub connecting: bool,
    /// The microphone is open: hands-free talk, or the talk keys are down.
    pub talking: bool,
    /// The microphone is on for the meter in the settings only.
    pub testing: bool,
    /// When the talk keys went down; none once they are up.
    pressed: Option<Instant>,
    pub level: Meter,
    pub question: Option<Question>,
    pub brain: brain::State,
    pub apps: Vec<RunningApp>,
    pub app: Option<RunningApp>,
    pub looking: bool,
    /// Providers whose key is there.
    pub stored: BTreeSet<&'static str>,
    /// The Claude and ChatGPT sign-ins (`brain::plans`); none while looking.
    pub plans: Option<BTreeMap<String, String>>,
    /// What it learned; none until it was read.
    pub memory: Option<brain::Memory>,
    pub keys: Keys,
    pub speech: Vec<String>,
    /// The speech model that downloads, and how far it is.
    pub download: Option<(String, f32)>,
    /// Esc twice and taking over work (the `input` group).
    pub takeover: bool,
    /// The consent question is on screen.
    pub consent: bool,
    pub error: Option<String>,
    pub tray: bool,
    pub host: Option<Host>,
    /// The logo for the sidebar, and the cache that keeps it.
    pub logo: Option<rune::Image>,
    pub images: Option<rune::ImageCache>,
    /// Counts what the status bar showed, so an old timer hides nothing new.
    shown: u64,
    /// What it said for this request, and until when the user reads it.
    said: Vec<(String, Instant)>,
    /// The ending in the status bar, and until when it stays.
    ending: Option<(Look, Instant)>,
}

/// Providers whose key is in the password store or the environment.
fn stored_keys() -> BTreeSet<&'static str> {
    PROVIDERS
        .iter()
        .filter(|p| p.key.is_some_and(keys::available))
        .map(|p| p.name)
        .collect()
}

impl Ui {
    pub fn new(cfg: Config, host: Option<Host>) -> Ui {
        Ui {
            model: TextEdit::new(cfg.model()),
            cfg,
            pane: Pane::Chat,
            open: None,
            ask: TextEdit::default(),
            key: TextEdit::default(),
            items: Vec::new(),
            label: String::new(),
            active: BTreeSet::new(),
            asked: false,
            connecting: false,
            talking: false,
            testing: false,
            pressed: None,
            level: Meter::default(),
            question: None,
            brain: brain::State::Off,
            apps: Vec::new(),
            app: None,
            looking: false,
            stored: BTreeSet::new(),
            plans: None,
            memory: None,
            keys: Keys::default(),
            speech: Vec::new(),
            download: None,
            takeover: false,
            consent: false,
            error: None,
            tray: false,
            host,
            logo: None,
            images: None,
            shown: 0,
            said: Vec::new(),
            ending: None,
        }
    }

    /// Run `f` after a while, on the window's thread.
    fn later(&self, wait: Duration, f: impl FnOnce(&mut Ui) + Send + 'static) {
        if let Some(h) = &self.host {
            let app = h.app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                app.update(move |s, _| f(s));
            });
        }
    }

    /// Run `work` off the window's thread and `then` back on it.
    fn background<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut Ui, T) + Send + 'static,
    ) {
        if let Some(h) = &self.host {
            let app = h.app.clone();
            std::thread::spawn(move || {
                let out = work();
                app.update(move |s, _| then(s, out));
            });
        }
    }

    /// What every start looks up in the background.
    pub fn begin(&mut self) {
        self.background(brain::speech_ready, |s, ready| s.speech = ready);
        self.start_brain();
        self.send_gain();
        self.read_memory();
        // A sign-in that is there already beats a demo or a missing key.
        self.background(
            || (stored_keys(), brain::plans()),
            |s, (stored, plans)| {
                s.stored = stored;
                s.plans = Some(plans);
                if let Some(name) = s.better_provider() {
                    s.choose_provider(name);
                }
            },
        );
        if self.cfg.effective_mode() == Mode::Background {
            self.find_apps();
        }
    }

    fn refresh_keys(&self) {
        self.background(stored_keys, |s, stored| s.stored = stored);
    }

    pub fn check_plans(&mut self) {
        self.plans = None;
        self.background(brain::plans, |s, plans| s.plans = Some(plans));
    }

    fn signed_in(&self, vendor: &str) -> bool {
        self.plans
            .as_ref()
            .and_then(|p| p.get(vendor))
            .is_some_and(|s| s == "ready")
    }

    /// The sign-in to use instead of a choice that can not work: the demo, a
    /// model without its key, or a program nobody is signed in with.
    fn better_provider(&self) -> Option<&'static str> {
        let now = self.cfg.provider();
        let works = match now.vendor {
            "fake" => false,
            v if self.cfg.plan() => self.signed_in(v),
            _ => now.key.is_none() || self.stored.contains(now.name),
        };
        if works || !self.items.is_empty() {
            return None;
        }
        PROVIDERS.iter().find(|p| self.signed_in(p.vendor)).map(|p| p.name)
    }

    // ------------------------------------------------------------ settings

    /// Only the running app: a test or a picture must never replace the
    /// user's own settings.
    fn save(&mut self) {
        if self.host.is_some()
            && let Err(e) = self.cfg.save()
        {
            self.error = Some(e);
        }
    }

    fn start_brain(&self) {
        if let Some(h) = &self.host {
            h.brain.run(&self.cfg);
        }
    }

    pub fn restart_brain(&mut self) {
        self.stop_task();
        if let Some(h) = &self.host {
            h.engine.send(Cmd::Disconnect);
        }
        self.start_brain();
    }

    pub fn brain_changed(&mut self, state: brain::State) {
        if let brain::State::Failed(why) = &state {
            self.error = Some(tf("The brain did not start: {}", why));
            self.settle();
        }
        self.brain = state;
        self.send_settings();
    }

    fn send_settings(&self) {
        if let (Some(h), brain::State::Starting { url } | brain::State::Ready { url }) = (&self.host, &self.brain) {
            h.engine.send(Cmd::Settings(Settings {
                brain: url.clone(),
                mode: self.cfg.effective_mode(),
                app: self.app.clone(),
                drive_consent: self.cfg.drive_consent,
                never_ask: self.cfg.never_asks(),
                takeover: self.cfg.takeover,
                stop_shortcut: self.keys.stop.is_some(),
            }));
        }
    }

    pub fn choose_provider(&mut self, name: &str) {
        self.cfg.provider = name.to_string();
        self.model = TextEdit::new(self.cfg.model());
        self.key = TextEdit::default();
        self.save();
        self.restart_brain();
    }

    pub fn save_model(&mut self) {
        let model = self.model.text.as_str().trim().to_string();
        if model != self.cfg.model() {
            self.cfg.models.insert(self.cfg.provider.clone(), model);
            self.model = TextEdit::new(self.cfg.model());
            self.save();
            self.restart_brain();
        }
    }

    pub fn save_key(&mut self) {
        let typed = std::mem::take(&mut self.key).text.as_str().trim().to_string();
        let Some(account) = self.cfg.provider().key.filter(|_| !typed.is_empty()) else {
            return;
        };
        self.background(move || keys::write(account, &typed), Ui::key_changed);
    }

    pub fn delete_key(&mut self) {
        if let Some(account) = self.cfg.provider().key {
            self.background(move || keys::delete(account), Ui::key_changed);
        }
    }

    fn key_changed(&mut self, done: Result<(), String>) {
        match done {
            Ok(()) => {
                self.refresh_keys();
                self.restart_brain();
            }
            Err(e) => self.error = Some(format!("{}: {e}", t("The password store did not open"))),
        }
    }

    pub fn choose_mode(&mut self, mode: Mode, full_access: bool) {
        self.cfg.mode = mode;
        self.cfg.full_access = full_access;
        if self.cfg.never_asks() && self.question.is_some() {
            self.answer(true); // the choice answers what is on screen, too
        }
        self.consent = mode == Mode::Drive && !self.cfg.drive_consent;
        self.save();
        self.send_settings();
        if self.cfg.effective_mode() == Mode::Background {
            self.find_apps();
        }
    }

    pub fn toggle_consent(&mut self) {
        self.allow_drive(!self.cfg.drive_consent);
    }

    pub fn allow_drive(&mut self, allowed: bool) {
        self.cfg.drive_consent = allowed;
        self.consent = false;
        if !allowed {
            if self.cfg.mode == Mode::Drive {
                self.cfg.mode = Mode::DryRun;
                self.cfg.full_access = false;
                self.stop_task();
            }
            // The desktop forgets it too and asks again next time.
            freefall_linux::portal::forget_grants();
        }
        self.save();
        self.send_settings();
    }

    pub fn find_apps(&mut self) {
        self.looking = true;
        let look = || {
            let first = freefall_linux::running_apps();
            // Turning accessibility on makes apps show up, a little later.
            std::thread::sleep(Duration::from_millis(1500));
            freefall_linux::running_apps().or(first)
        };
        self.background(look, |s, found| {
            s.looking = false;
            match found {
                Ok(apps) => {
                    s.apps = apps;
                    if !s.app.as_ref().is_some_and(|a| s.apps.contains(a)) {
                        s.app = None;
                        s.send_settings();
                    }
                }
                Err(e) => s.error = Some(e),
            }
        });
    }

    pub fn choose_app(&mut self, pid: &str) {
        self.app = self.apps.iter().find(|a| a.pid.to_string() == pid).cloned();
        self.send_settings();
    }

    pub fn choose_speech(&mut self, id: &str) {
        self.cfg.speech = id.to_string();
        self.save();
        self.restart_brain();
    }

    pub fn choose_language(&mut self, code: &str) {
        self.cfg.language = code.to_string();
        self.save();
        self.restart_brain();
    }

    /// The slider in the settings; `done` once it is let go.
    pub fn boost_mic(&mut self, db: f32, done: bool) {
        self.cfg.mic_boost = db;
        self.send_gain();
        if done {
            self.save();
        }
    }

    fn send_gain(&self) {
        if let Some(h) = &self.host {
            h.engine.send(Cmd::Gain(self.cfg.mic_gain()));
        }
    }

    /// The meter in the settings without a conversation.
    pub fn test_mic(&mut self, on: bool) {
        if self.talking || self.testing == on {
            return;
        }
        self.testing = on;
        self.level.set(0.0);
        if let Some(h) = &self.host {
            h.engine.send(Cmd::TestMic(on));
        }
    }

    pub fn show(&mut self, pane: Pane) {
        self.open = None;
        self.pane = pane;
        self.test_mic(false);
        if pane == Pane::Memory {
            self.read_memory();
        }
    }

    /// Read it again, and say what is new.
    fn read_memory(&self) {
        self.background(|| brain::memory(&[]), |s, m| s.memory_read(m));
    }

    fn memory_read(&mut self, now: Option<brain::Memory>) {
        let Some(now) = now else { return };
        if let Some(old) = self.memory.take() {
            for fact in now.facts.iter().filter(|f| !old.facts.contains(f)) {
                self.push(Item::Note(tf("Remembered: {}", fact)));
            }
        }
        self.memory = Some(now);
    }

    pub fn forget(&mut self, fact: String) {
        self.background(
            move || brain::memory(&["forget", "--", &fact]),
            |s, m| s.memory = m.or(s.memory.take()),
        );
    }

    pub fn forget_all(&mut self) {
        self.background(
            || brain::memory(&["clear"]),
            |s, m| {
                s.memory = m.or(s.memory.take());
                s.restart_brain(); // it still knows the conversation
            },
        );
    }

    pub fn toggle_takeover(&mut self) {
        self.cfg.takeover = !self.cfg.takeover;
        self.save();
        self.send_settings();
    }

    pub fn toggle_learning(&mut self) {
        self.cfg.learn = !self.cfg.learn;
        self.save();
        self.restart_brain();
    }

    pub fn install_speech(&mut self) {
        let Some(h) = self.host.clone().filter(|_| self.download.is_none()) else {
            return;
        };
        let id = self.cfg.speech.clone();
        self.download = Some((id.clone(), 0.0));
        let progress = move |p: f32| {
            h.app.update(move |s, _| {
                if let Some((_, at)) = s.download.as_mut() {
                    *at = p;
                }
            });
        };
        self.background(
            move || (brain::install_speech(&id, progress), brain::speech_ready()),
            |s, (done, ready)| {
                s.download = None;
                s.speech = ready;
                match done {
                    Ok(()) => s.restart_brain(),
                    Err(e) => s.error = Some(tf("The download failed: {}", &e)),
                }
            },
        );
    }

    /// Push to talk has a model to turn it into text.
    pub fn speech_usable(&self) -> bool {
        if self.cfg.speech == crate::config::SPEECH_CLOUD {
            self.stored.contains("OpenAI")
        } else {
            self.speech.contains(&self.cfg.speech)
        }
    }

    pub fn keys_bound(&mut self, keys: Keys) {
        self.keys = keys;
        self.send_settings();
    }

    // ------------------------------------------------------------ requests

    pub fn busy(&self) -> bool {
        self.asked || self.connecting || !self.active.is_empty()
    }

    /// Whether a request can go out, and what the user must do first.
    fn ready(&mut self) -> bool {
        match self.cfg.effective_mode() {
            Mode::Background if self.app.is_none() => {
                self.error = Some(t("First pick the app Freefall may work in.").into());
                self.pane = Pane::Chat;
            }
            Mode::Drive if !self.cfg.drive_consent => {
                self.consent = true;
                self.pane = Pane::Chat;
            }
            _ => match &self.brain {
                brain::State::Failed(_) | brain::State::Off => {
                    self.start_brain();
                    self.error =
                        Some(t("Freefall was not running and starts again. Try once more in a moment.").into());
                }
                _ => return true,
            },
        }
        if let Some(h) = &self.host {
            h.app.open();
        }
        false
    }

    pub fn submit(&mut self) {
        let text = self.ask.text.as_str().trim().to_string();
        if text.is_empty() || !self.ready() {
            return;
        }
        self.ask = TextEdit::default();
        self.error = None;
        self.push(Item::You(text.clone()));
        self.asked = true;
        if let Some(h) = &self.host {
            h.engine.send(Cmd::Ask(text));
        }
        self.show_hud(Look::Busy {
            title: t("Thinking").into(),
            detail: None,
        });
        self.step_aside();
    }

    /// In whole-desktop mode the window goes away while it works: Freefall
    /// must not be able to click its own settings.
    fn step_aside(&self) {
        if let Some(h) = &self.host
            && self.cfg.effective_mode() == Mode::Drive
            && self.tray
        {
            h.app.close();
        }
    }

    /// The talk keys went down: hands-free talk goes on or off, or push to
    /// talk begins.
    pub fn talk_pressed(&mut self) {
        let held = self.pressed.replace(Instant::now());
        // Not every desktop says when keys go up. With one that does not,
        // push to talk ends with the next press.
        if held.is_none_or(|t| t.elapsed() > REPEAT) {
            self.toggle_talk();
        }
    }

    pub fn talk_released(&mut self) {
        if self.pressed.take().is_some() && self.cfg.hold_to_talk && self.talking {
            self.let_go();
        }
    }

    pub fn choose_talk(&mut self, hold: bool) {
        if hold != self.cfg.hold_to_talk {
            if self.talking {
                self.end_talk();
            }
            self.cfg.hold_to_talk = hold;
            self.save();
        }
    }

    /// Push to talk is over: what was said goes out.
    fn let_go(&mut self) {
        self.set_talking(false);
        if let Some(h) = &self.host {
            h.engine.send(Cmd::LetGo(Instant::now()));
        }
        if !self.busy() {
            self.show_hud(Look::Busy {
                title: t("Understanding").into(),
                detail: None,
            });
        }
        self.step_aside();
    }

    /// Hands-free, Freefall listens until the next press, also while it
    /// works. The microphone button uses this for push to talk, too: one
    /// click to start, one to send.
    pub fn toggle_talk(&mut self) {
        let hold = self.cfg.hold_to_talk;
        if self.talking {
            if hold {
                self.let_go();
            } else {
                self.end_talk();
            }
            return;
        }
        if !self.speech_usable() {
            self.error = Some(t("Voice needs a speech model first. Download one here.").into());
            self.pane = Pane::Voice;
            if let Some(h) = &self.host {
                h.app.open();
            }
            return;
        }
        if !self.ready() {
            return;
        }
        self.error = None;
        if hold && self.busy() && self.cfg.effective_mode() == Mode::Drive {
            // The engine ends the task: its typing and held keys do not mix.
            self.settle();
            self.push(Item::Note(t("Stopped").into()));
        }
        self.set_talking(true);
        if let Some(h) = &self.host {
            h.engine.send(if hold { Cmd::Hold } else { Cmd::Talk(true) });
        }
        if hold || !self.busy() {
            self.show_hud(Look::Listening);
        }
        if !hold {
            self.step_aside();
        }
    }

    /// The microphone goes off; a running task goes on.
    fn end_talk(&mut self) {
        self.set_talking(false);
        if let Some(h) = &self.host {
            h.engine.send(Cmd::Talk(false));
        }
        // The meter goes out either way; an answer stays to be read.
        if !self.busy() && self.unread_ending().is_none() {
            self.linger(Look::Done {
                text: if self.cfg.hold_to_talk {
                    t("Nothing was sent").into()
                } else {
                    t("Freefall no longer listens").into()
                },
                good: true,
                under: None,
            });
        }
    }

    fn set_talking(&mut self, on: bool) {
        self.talking = on;
        self.testing = false;
        self.level.set(0.0);
        if let Some(h) = &self.host {
            let hold = self.cfg.hold_to_talk;
            h.hud.update(move |s, _| {
                s.talking = on;
                s.hold = hold;
            });
        }
    }

    /// The stop keys and buttons: first what runs, and the conversation goes
    /// on. With nothing running, they end the conversation.
    pub fn stop(&mut self) {
        if self.busy() {
            self.stop_task();
        } else if self.talking {
            self.end_talk();
        }
    }

    fn stop_task(&mut self) {
        if let Some(h) = &self.host {
            h.engine.stop();
        }
        if self.busy() {
            self.settle();
            self.push(Item::Note(t("Stopped").into()));
            self.linger(Look::Done {
                text: t("Stopped").into(),
                good: false,
                under: None,
            });
        }
    }

    /// Nothing runs any more.
    fn settle(&mut self) {
        self.active.clear();
        self.asked = false;
        self.connecting = false;
        self.question = None;
        for i in &mut self.items {
            if let Item::Step { done, .. } = i {
                *done = true;
            }
        }
    }

    pub fn answer(&mut self, approved: bool) {
        let Some(q) = self.question.take() else { return };
        if let Some(h) = &self.host {
            h.engine.send(Cmd::Confirm { id: q.id, approved });
        }
        let word = if approved {
            tf("Allowed: {}", &q.summary)
        } else {
            tf("Not allowed: {}", &q.summary)
        };
        self.push(Item::Note(word));
        self.show_hud(Look::Busy {
            title: t("Working").into(),
            detail: None,
        });
    }

    fn push(&mut self, item: Item) {
        self.items.push(item);
        if self.items.len() > KEEP_ITEMS {
            self.items.drain(..self.items.len() - KEEP_ITEMS);
        }
    }

    // ------------------------------------------------------------ the engine

    pub fn event(&mut self, e: Event) {
        match e {
            Event::Connecting => {
                self.connecting = true;
                self.show_hud(Look::Busy {
                    title: t("Connecting").into(),
                    detail: Some(t("Your desktop may ask you").into()),
                });
            }
            Event::Connected => {
                self.connecting = false;
                if self.busy() {
                    self.show_hud(Look::Busy {
                        title: t("Thinking").into(),
                        detail: None,
                    });
                } else if self.talking {
                    self.show_hud(Look::Listening);
                }
            }
            Event::Disconnected => {
                self.active.clear();
                self.connecting = false;
                self.question = None;
            }
            Event::Recording(true) => {}
            Event::Recording(false) => {
                self.testing = false;
                // Off because of a problem, which comes as an event of its own.
                if self.talking {
                    self.set_talking(false);
                }
            }
            Event::Heard => {
                // It may be only a noise: what the user still reads stays.
                if !self.busy() && self.unread_ending().is_none() {
                    self.show_hud(Look::Busy {
                        title: t("Understanding").into(),
                        detail: None,
                    });
                }
                self.asked = true;
            }
            Event::Unheard => {
                self.asked = false;
                if !self.busy() {
                    self.rest();
                }
            }
            Event::Level(l) => self.level.set(l),
            Event::Label(l) => self.label = l,
            Event::Task { id, state, title, note } => self.task(id, &state, title, note),
            Event::Say(text) => {
                let after = self
                    .said
                    .last()
                    .map_or(Instant::now(), |(_, t)| (*t).max(Instant::now()));
                self.said.push((text.clone(), after + reading_time(&text)));
                self.show_working(None);
                self.push(Item::Said(text));
            }
            // A step still on its way after a stop is refused, not news.
            Event::Step(Step::Start { .. }) if !self.busy() => {}
            Event::Step(Step::Start { line, .. }) => {
                if let Some(what) = steps::describe(&line) {
                    self.show_working(Some(what.clone()));
                    self.push(Item::Step {
                        what,
                        done: false,
                        error: None,
                    });
                }
            }
            Event::Step(Step::End { line, error }) => {
                let what = steps::describe(&line);
                let open = self.items.iter_mut().rev().find_map(|i| match i {
                    Item::Step {
                        what: w,
                        done,
                        error: e,
                    } if !*done && Some(&*w) == what.as_ref() => Some((done, e)),
                    _ => None,
                });
                if let Some((done, e)) = open {
                    *done = true;
                    *e = error.map(|e| steps::reason(&e));
                }
            }
            // A task from before the user chose full access may still ask.
            Event::Confirm { id, summary, .. } if self.cfg.never_asks() => {
                self.push(Item::Note(tf("Allowed: {}", &summary)));
                if let Some(h) = &self.host {
                    h.engine.send(Cmd::Confirm { id, approved: true });
                }
            }
            Event::Confirm { id, summary, seconds } => {
                let wait = Duration::try_from_secs_f64(seconds).unwrap_or_default();
                self.question = Some(Question {
                    id,
                    summary,
                    until: Instant::now() + wait,
                });
                self.ask_user();
            }
            Event::Error(text) => {
                self.asked = false;
                self.connecting = false;
                let text = problem(&text);
                self.push(Item::Problem(text.clone()));
                self.linger(Look::Done {
                    text,
                    good: false,
                    under: None,
                });
            }
            Event::Stopped => {
                // Esc twice in some other app, with nothing running, is no news.
                if self.busy() {
                    self.settle();
                    self.push(Item::Note(t("Stopped").into()));
                    self.linger(Look::Done {
                        text: t("Stopped").into(),
                        good: false,
                        under: None,
                    });
                }
            }
            Event::TookOver => {
                self.settle();
                self.push(Item::Note(t("You took over, so Freefall let go.").into()));
                self.linger(Look::Done {
                    text: t("You took over, so Freefall let go.").into(),
                    good: false,
                    under: None,
                });
            }
        }
    }

    fn task(&mut self, id: String, state: &str, title: String, note: Option<String>) {
        self.asked = false;
        if matches!(state, "active" | "queued") {
            // A spoken request shows up here for the first time.
            let new = self.active.insert(id);
            if new {
                self.said.clear();
                self.ending = None;
                self.show_hud(Look::Busy {
                    title: t("Thinking").into(),
                    detail: Some(title.clone()),
                });
                self.step_aside();
            }
            let known = self.items.iter().rev().find_map(|i| match i {
                Item::You(text) => Some(text),
                _ => None,
            }) == Some(&title);
            if new && !known && !title.trim().is_empty() {
                self.push(Item::You(title));
            }
            return;
        }
        if !self.active.remove(&id) {
            return;
        }
        if self.cfg.learn {
            self.read_memory();
        }
        if !self.active.is_empty() {
            return;
        }
        self.question = None;
        let after = self
            .items
            .iter()
            .rposition(|i| matches!(i, Item::You(_)))
            .map_or(0, |i| i + 1);
        // The answer comes as a note; one word of the brain's own is none,
        // and what it said aloud shows already.
        let answer = note.filter(|n| state == "done" && !["done", "asked", "answered"].contains(&n.as_str()));
        let mut closing = None;
        if let Some(text) = answer {
            let spoken: Vec<&str> = self.items[after..]
                .iter()
                .filter_map(|i| match i {
                    Item::Said(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect();
            if !spoken.join(" ").contains(&text) {
                self.push(Item::Said(text.clone()));
                closing = Some(text);
            }
        }
        let said = self.items[after..].iter().rev().find_map(|i| match i {
            Item::Said(text) => Some(text.clone()),
            _ => None,
        });
        let trouble = self.items[after..]
            .iter()
            .any(|i| matches!(i, Item::Problem(_) | Item::Note(_)));
        if state == "done" && said.is_none() {
            self.push(Item::Note(t("Done").into()));
        }
        // A stop or a problem already shows why it ended.
        if state == "done" || !trouble {
            let word = if state == "done" { t("Done") } else { t("Stopped") };
            // The closing line comes right after an explanation. It goes under
            // it: in its place, nobody could read the explanation.
            let (text, under) = match self.unread() {
                Some(unread) => (unread, closing),
                None => (said.unwrap_or_else(|| word.into()), None),
            };
            self.linger(Look::Done {
                text,
                good: state == "done",
                under,
            });
        }
    }

    // ------------------------------------------------------------ the status bar

    fn show_hud(&mut self, look: Look) {
        self.shown += 1;
        // A question stays until it is answered.
        if self.question.is_some() && !matches!(look, Look::Ask { .. }) {
            return;
        }
        if let Some(h) = &self.host {
            h.hud.update(move |s, _| s.look = look);
            h.hud.show();
        }
    }

    /// What it said and the user had no time to read yet.
    fn unread(&self) -> Option<String> {
        let now = Instant::now();
        let lines: Vec<&str> = self
            .said
            .iter()
            .filter(|(_, until)| *until > now)
            .map(|(text, _)| text.as_str())
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn unread_ending(&self) -> Option<&(Look, Instant)> {
        self.ending.as_ref().filter(|(_, until)| *until > Instant::now())
    }

    /// The step it is at, under what it said last while that is being read.
    fn show_working(&mut self, step: Option<String>) {
        self.show_hud(Look::Busy {
            title: self.unread().unwrap_or_else(|| t("Working").into()),
            detail: step,
        });
    }

    /// Show how it ended, for as long as reading it takes.
    fn linger(&mut self, look: Look) {
        let wait = match &look {
            Look::Done { text, under, .. } => {
                reading_time(&format!("{text}{}", under.as_deref().unwrap_or_default())).max(LINGER)
            }
            _ => LINGER,
        };
        self.said.clear();
        self.ending = Some((look.clone(), Instant::now() + wait));
        self.show_ending(look, wait);
    }

    fn show_ending(&mut self, look: Look, wait: Duration) {
        self.show_hud(look);
        let mine = self.shown;
        self.later(wait, move |s| {
            if s.shown == mine {
                s.dismiss();
            }
        });
    }

    /// The user has read it, or had the time to.
    pub fn dismiss(&mut self) {
        self.ending = None;
        self.rest();
    }

    /// Nothing to report: the bar goes away, unless the microphone is open.
    /// Then it stays, so nobody forgets that.
    /// An ending that is still being read comes back first.
    fn rest(&mut self) {
        if let Some((look, until)) = self.unread_ending().cloned() {
            self.show_ending(look, until.saturating_duration_since(Instant::now()));
        } else if self.talking {
            self.show_hud(Look::Listening);
        } else if let Some(h) = &self.host {
            h.hud.hide();
        }
    }

    /// The question with its countdown, once a second.
    fn ask_user(&mut self) {
        let Some(q) = &self.question else { return };
        let left = q.seconds();
        if left == 0 {
            self.question = None;
            self.push(Item::Note(t("No answer in time, so Freefall left it.").into()));
            self.show_hud(Look::Busy {
                title: t("Thinking").into(),
                detail: None,
            });
            return;
        }
        let (id, look) = (
            q.id.clone(),
            Look::Ask {
                summary: q.summary.clone(),
                seconds: left,
            },
        );
        self.show_hud(look);
        self.later(Duration::from_secs(1), move |s| {
            if s.question.as_ref().is_some_and(|q| q.id == id) {
                s.ask_user();
            }
        });
    }
}

/// The messages people meet most, in their words.
fn problem(text: &str) -> String {
    match text {
        "the microphone went away" => t("The microphone went away, so Freefall no longer listens.").into(),
        "the user cancelled the portal dialog" => {
            t("You did not share the screen, so Freefall could not start.").into()
        }
        "No speech heard" => t("No speech heard").into(),
        "not set up yet" => t("Freefall is still starting. Try again in a moment.").into(),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui() -> Ui {
        crate::i18n::set_language("en");
        let mut ui = Ui::new(Config::default(), None);
        ui.brain = brain::State::Ready { url: String::new() };
        ui.speech = vec![ui.cfg.speech.clone()];
        ui
    }

    fn task(id: &str, state: &str, title: &str) -> Event {
        Event::Task {
            id: id.into(),
            state: state.into(),
            title: title.into(),
            note: (state == "done").then(|| "Here it is, with the answer".into()),
        }
    }

    #[test]
    fn a_typed_and_a_spoken_task_each_show_once() {
        let mut s = ui();
        s.ask = TextEdit::new("open the mail");
        s.submit();
        assert!(s.busy() && s.ask.text.is_empty());
        s.event(task("1", "active", "open the mail"));
        s.event(Event::Step(Step::Start {
            line: "click 1 2".into(),
            at: None,
        }));
        s.event(Event::Step(Step::End {
            line: "click 1 2".into(),
            error: Some("stale_target".into()),
        }));
        s.event(Event::Say("Here it is".into()));
        s.event(task("1", "done", "open the mail"));
        assert!(!s.busy());
        s.toggle_talk();
        s.event(Event::Heard);
        assert!(s.busy() && s.talking);
        s.event(task("2", "active", "now close it"));
        assert_eq!(
            s.items,
            [
                Item::You("open the mail".into()),
                Item::Step {
                    what: "Click".into(),
                    done: true,
                    error: Some("that element is gone".into())
                },
                Item::Said("Here it is".into()),
                Item::Said("Here it is, with the answer".into()),
                Item::You("now close it".into()),
            ]
        );
    }

    #[test]
    fn an_explanation_is_not_covered_by_the_closing_line() {
        let mut s = ui();
        let long = "The date is set in the last line, because the form takes the first one. ".repeat(3);
        s.event(task("1", "active", "explain it"));
        s.event(Event::Say(long.clone()));
        s.event(task("1", "done", "explain it"));
        let shown = |s: &Ui| s.unread_ending().cloned();
        let (look, until) = shown(&s).unwrap();
        assert_eq!(
            look,
            Look::Done {
                text: long,
                good: true,
                under: Some("Here it is, with the answer".into())
            }
        );
        assert!(until > Instant::now() + Duration::from_secs(15), "time to read it");
        // An open microphone hears noises all the time, and goes off.
        s.toggle_talk();
        s.event(Event::Heard);
        s.event(Event::Unheard);
        s.toggle_talk();
        assert_eq!(shown(&s).unwrap().0, look);
        // The next request is what counts then, and what it said is old.
        s.event(task("2", "active", "thanks"));
        assert!(shown(&s).is_none() && s.unread().is_none());
        // Said long ago: the closing line alone.
        s.event(Event::Say("Opening it".into()));
        s.said[0].1 = Instant::now();
        s.event(task("2", "done", "thanks"));
        assert!(matches!(shown(&s).unwrap().0, Look::Done { under: None, text, .. } if text.contains("answer")));
        s.dismiss();
        assert!(shown(&s).is_none());
    }

    #[test]
    fn one_press_starts_the_conversation_and_the_next_one_ends_it() {
        let mut s = ui();
        s.talk_pressed();
        s.talk_pressed(); // the desktop repeats a held key
        s.talk_released();
        assert!(s.talking);
        s.talk_pressed();
        s.talk_released();
        assert!(!s.talking && !s.busy());
        s.speech.clear();
        s.talk_pressed();
        assert!(!s.talking && s.pane == Pane::Voice);
    }

    #[test]
    fn push_to_talk_listens_only_while_the_keys_are_down() {
        let mut s = ui();
        s.talk_pressed();
        s.talk_released();
        s.choose_talk(true);
        assert!(!s.talking, "a change ends the conversation");
        s.talk_pressed();
        s.talk_pressed(); // the desktop repeats held keys
        assert!(s.talking);
        s.talk_released();
        assert!(!s.talking);
        s.talk_released();
        assert!(!s.talking);
        s.event(Event::Heard);
        s.event(task("1", "active", "open the mail"));
        s.cfg.provider = "Claude".into();
        s.cfg.mode = Mode::Drive;
        s.cfg.drive_consent = true;
        s.talk_pressed();
        assert!(s.talking && !s.busy(), "held keys and its typing do not mix");
        s.stop();
        assert!(!s.talking, "nothing goes out");
        s.talk_released();
        // The microphone button: one click to start, one to send.
        s.toggle_talk();
        assert!(s.talking);
        s.toggle_talk();
        assert!(!s.talking);
    }

    #[test]
    fn a_conversation_outlives_tasks_stops_and_noise() {
        let mut s = ui();
        s.toggle_talk();
        s.event(Event::Heard);
        s.event(Event::Unheard);
        assert!(s.talking && !s.busy());
        s.event(Event::Heard);
        s.event(task("1", "active", "write to Anna"));
        s.event(Event::Heard); // said while it works
        s.event(task("1", "stopped", "write to Anna"));
        s.event(task("2", "active", "no, to Ben"));
        assert!(s.talking && s.busy());
        s.stop();
        assert!(s.talking && !s.busy(), "first what runs");
        s.stop();
        assert!(!s.talking, "then the microphone");
    }

    #[test]
    fn drive_needs_consent_and_background_an_app() {
        let mut s = ui();
        s.cfg.provider = "OpenAI".into();
        s.ask = TextEdit::new("x");
        s.cfg.mode = Mode::Drive;
        s.submit();
        assert!(s.consent && s.items.is_empty());
        s.cfg.mode = Mode::Background;
        s.submit();
        assert!(s.error.is_some() && s.items.is_empty());
        s.app = Some(RunningApp {
            pid: 1,
            name: "KCalc".into(),
        });
        s.submit();
        assert_eq!(s.items.len(), 1);
    }

    #[test]
    fn full_access_asks_nothing_and_ends_with_the_mode() {
        let mut s = ui();
        s.cfg.provider = "Claude".into();
        s.cfg.drive_consent = true;
        let ask = || Event::Confirm {
            id: "q".into(),
            summary: "click Send".into(),
            seconds: 60.0,
        };
        s.cfg.mode = Mode::Drive;
        s.event(ask());
        assert!(s.question.is_some());
        s.question = None;
        s.cfg.full_access = true;
        s.event(ask());
        assert!(s.question.is_none() && s.items.len() == 1);
        s.cfg.mode = Mode::Background;
        s.event(ask());
        assert!(s.question.is_some());
    }

    #[test]
    fn only_new_facts_are_news() {
        let mut s = ui();
        let memory = |facts: &[&str]| {
            Some(brain::Memory {
                facts: facts.iter().map(|f| f.to_string()).collect(),
                tasks: Vec::new(),
            })
        };
        s.memory_read(memory(&["uses Firefox"]));
        assert!(s.items.is_empty(), "known from the last time");
        s.memory_read(None);
        s.memory_read(memory(&["uses Firefox", "mail is in Thunderbird"]));
        assert_eq!(s.items, [Item::Note("Remembered: mail is in Thunderbird".into())]);
    }

    #[test]
    fn a_sign_in_replaces_only_what_can_not_work() {
        let mut u = ui();
        u.plans = Some([("claude-code".to_string(), "ready".to_string())].into());
        assert_eq!(u.better_provider(), Some("Claude"), "the demo");
        u.cfg.provider = "Anthropic".into();
        assert_eq!(u.better_provider(), Some("Claude"), "no key");
        u.stored = ["Anthropic"].into();
        assert_eq!(u.better_provider(), None);
        u.cfg.provider = "ChatGPT".into();
        assert_eq!(u.better_provider(), Some("Claude"), "not signed in there");
        u.cfg.provider = "Ollama".into();
        assert_eq!(u.better_provider(), None);
        u.plans = None;
        u.cfg.provider = "Demo".into();
        assert_eq!(u.better_provider(), None, "nobody is signed in");
    }
}
