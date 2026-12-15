//! The client as one background thread for a graphical app: it holds the
//! session with the brain, the microphone and the user's stop, and reports
//! everything as [`Event`]s. The window only sends [`Cmd`]s and draws.
//!
//! - One session at a time, opened for the first request and closed after a
//!   while without one, so the screen is shared only around a task.
//! - Push to talk records here and reaches the brain only once the user let
//!   go: a tap by accident sends nothing.
//! - A stop is a flag the session checks before every command, so it works
//!   while a batch runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::safety::{ConfirmPolicy, UserEvent};
use freefall_client_core::session::Step;
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};

use crate::mic::{self, Mic};
use crate::{CLIENT_NAME, Real, monitor, require_monitor};

/// What the next request runs with.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// `ws://127.0.0.1:PORT/v1/session`.
    pub brain: String,
    pub mode: Mode,
    /// Background mode: the one app to act in.
    pub app: Option<crate::RunningApp>,
    /// The user allowed the agent to use the mouse and keyboard.
    pub drive_consent: bool,
    /// The app has a stop shortcut the desktop bound to real keys.
    pub stop_shortcut: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Settings(Settings),
    Ask(String),
    TalkStart,
    TalkStop,
    Confirm { id: String, approved: bool },
    Disconnect,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Opening a session: the desktop may be asking the user something.
    Connecting,
    Connected,
    Disconnected,
    /// The microphone went on or off.
    Recording(bool),
    /// A slip on the keys: nothing was sent.
    TooShort,
    /// How loud the user is, 0 to 1.
    Level(f32),
    /// The brain's one-word state: Listening, Thinking, Working, ...
    Label(String),
    Task {
        id: String,
        state: String,
        title: String,
        /// The newest note on it: the answer, once it is done.
        note: Option<String>,
    },
    Say(String),
    Step(Step),
    Confirm {
        id: String,
        summary: String,
        seconds: f64,
    },
    Error(String),
    /// Everything the agent was doing ended because the user said so.
    Stopped,
    /// The user used the mouse or keyboard, so the agent let go.
    TookOver,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// Opens the backends; tests pass fakes.
pub type Open = Box<dyn Fn(Mode, Option<&str>) -> Result<Real, String> + Send>;

/// How long a session stays open without a task. Background mode asks for
/// the window again each time, so it stays longer.
const IDLE: Duration = Duration::from_secs(60);
const IDLE_PRIVATE: Duration = Duration::from_secs(15 * 60);
const BRAIN_START: Duration = Duration::from_secs(20);
const FRAME_EVERY: Duration = Duration::from_millis(500);
/// Shorter than this is a slip on the keys, not speech.
const MIN_TALK_S: f32 = 0.35;
const LAST_WORDS: Duration = Duration::from_millis(120);
/// The brain takes at most two minutes.
const MAX_TALK_S: f32 = 115.0;

/// The window's end. Dropping it ends the thread.
#[derive(Clone)]
pub struct Engine {
    tx: Sender<Cmd>,
    stop: Arc<AtomicBool>,
}

impl Engine {
    #[cfg(target_os = "linux")]
    pub fn start(sink: Sink) -> Engine {
        Engine::start_with(sink, Box::new(crate::gui_backends))
    }

    pub fn start_with(sink: Sink, open: Open) -> Engine {
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        std::thread::Builder::new()
            .name("freefall-engine".into())
            .spawn(move || {
                Worker {
                    rx,
                    stop: flag,
                    sink,
                    open,
                    settings: None,
                    live: None,
                    talk: None,
                }
                .run()
            })
            .expect("the engine thread starts");
        Engine { tx, stop }
    }

    pub fn send(&self, cmd: Cmd) {
        // A new request is the user's word that a stop is over.
        if matches!(cmd, Cmd::Ask(_) | Cmd::TalkStart) {
            self.stop.store(false, SeqCst);
        }
        let _ = self.tx.send(cmd);
    }

    /// Stop everything now, even in the middle of a batch.
    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
    }
}

/// An open session with the brain.
struct Live {
    client: Client<WsTransport>,
    settings: Settings,
    /// Tasks the brain works on.
    active: Vec<String>,
    /// Sent, and the brain has not answered with a task yet.
    asked: Option<Instant>,
    last_use: Instant,
    last_frame: Instant,
}

impl Live {
    fn busy(&self) -> bool {
        !self.active.is_empty() || self.asked.is_some_and(|t| t.elapsed() < Duration::from_secs(45))
    }
}

struct Talk {
    mic: Mic,
    pcm: Vec<u8>,
}

struct Worker {
    rx: Receiver<Cmd>,
    stop: Arc<AtomicBool>,
    sink: Sink,
    open: Open,
    settings: Option<Settings>,
    live: Option<Live>,
    talk: Option<Talk>,
}

impl Worker {
    fn emit(&self, e: Event) {
        (self.sink)(e);
    }

    fn run(mut self) {
        loop {
            let idle = self.live.is_none() && self.talk.is_none();
            let wait = if idle {
                Duration::from_secs(3600)
            } else if self.live.is_some() {
                Duration::ZERO // the brain's socket is where it waits
            } else {
                Duration::from_millis(25)
            };
            match self.rx.recv_timeout(wait) {
                Ok(cmd) => self.command(cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.listen();
            if let Err(e) = self.turn() {
                self.close();
                self.emit(Event::Error(e));
            }
        }
    }

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Settings(s) => {
                // A session is made for one set of settings. Never swap it
                // under a running task: the next request opens a new one.
                self.settings = Some(s);
                if self.live.as_ref().is_some_and(|l| !l.busy()) && self.outdated() {
                    self.close();
                }
            }
            Cmd::Ask(text) => {
                let sent = self.connected().and_then(|l| {
                    l.client.capture_once()?;
                    l.client.send_text(&text)?;
                    l.asked = Some(Instant::now());
                    Ok(())
                });
                self.report(sent);
            }
            Cmd::TalkStart if self.talk.is_none() => match Mic::start() {
                Ok(mic) => {
                    self.talk = Some(Talk { mic, pcm: Vec::new() });
                    self.emit(Event::Recording(true));
                }
                Err(e) => self.emit(Event::Error(e)),
            },
            Cmd::TalkStart => {}
            Cmd::TalkStop => self.end_talk(),
            Cmd::Confirm { id, approved } => {
                if let Some(l) = self.live.as_mut() {
                    let sent = l.client.reply_confirm(&id, approved).map(|_| ());
                    self.report(sent);
                }
            }
            Cmd::Disconnect => self.close(),
        }
    }

    /// Nothing was sent: say why, and drop a session that no longer works.
    fn report(&mut self, sent: Result<(), String>) {
        match sent {
            Ok(()) => {}
            Err(_) if self.stop.load(SeqCst) => self.emit(Event::Stopped),
            Err(e) => {
                self.close();
                self.emit(Event::Error(e));
            }
        }
    }

    fn close(&mut self) {
        if self.live.take().is_some() {
            self.emit(Event::Disconnected);
        }
    }

    fn outdated(&self) -> bool {
        self.live.as_ref().map(|l| &l.settings) != self.settings.as_ref()
    }

    /// Collect what the microphone heard.
    fn listen(&mut self) {
        let Some(t) = self.talk.as_mut() else { return };
        let mut level = None;
        for chunk in t.mic.chunks.try_iter() {
            level = Some(mic::level(&chunk));
            t.pcm.extend_from_slice(&chunk);
        }
        let full = mic::seconds(t.pcm.len()) >= MAX_TALK_S;
        if let Some(l) = level {
            self.emit(Event::Level(l));
        }
        if self.stop.load(SeqCst) {
            self.talk = None; // thrown away
            self.emit(Event::Recording(false));
        } else if full {
            self.end_talk();
        }
    }

    fn end_talk(&mut self) {
        let Some(mut t) = self.talk.take() else { return };
        // The last words are still on their way from the microphone.
        let end = Instant::now() + LAST_WORDS;
        while Instant::now() < end {
            if let Ok(chunk) = t.mic.chunks.recv_timeout(Duration::from_millis(20)) {
                t.pcm.extend_from_slice(&chunk);
            }
        }
        let pcm = std::mem::take(&mut t.pcm);
        drop(t);
        self.emit(Event::Recording(false));
        if mic::seconds(pcm.len()) < MIN_TALK_S {
            self.emit(Event::TooShort);
            return;
        }
        let sent = self.connected().and_then(|l| {
            l.client.capture_once()?;
            for chunk in pcm.chunks(32 * 1024) {
                l.client.send_audio(chunk)?;
            }
            l.client.end_audio()?;
            l.asked = Some(Instant::now());
            Ok(())
        });
        self.report(sent);
    }

    /// The session for the current settings, opened if there is none.
    fn connected(&mut self) -> Result<&mut Live, String> {
        let settings = self.settings.clone().ok_or("not set up yet")?;
        if self.live.is_some() && self.outdated() {
            self.close();
        }
        if self.live.is_none() {
            self.emit(Event::Connecting);
            let live = self.connect(settings)?;
            self.live = Some(live);
            self.emit(Event::Connected);
            if self.stop.load(SeqCst) {
                return Err("stopped".into()); // while the desktop was asking
            }
        }
        let live = self.live.as_mut().ok_or("no session")?;
        live.client.poll_user()?; // what the user did since the last task is not a takeover
        live.client.resume();
        live.last_use = Instant::now();
        Ok(live)
    }

    fn connect(&self, s: Settings) -> Result<Live, String> {
        let private = match (s.mode, &s.app) {
            (Mode::Background, None) => return Err("pick an app first".into()),
            (Mode::Background, Some(app)) => Some(app.clone()),
            _ => None,
        };
        if s.mode == Mode::Drive && !s.drive_consent {
            return Err("mouse and keyboard are not allowed yet".into());
        }
        // First the brain: no desktop dialog for a session that can not start.
        let transport = self.reach(&s.brain)?;
        let query = private.as_ref().map(|a| format!("pid:{}", a.pid));
        let real = (self.open)(s.mode, query.as_deref())?;
        let monitor = match real.monitor {
            None if s.stop_shortcut => monitor::ChannelMonitor::idle(),
            m => require_monitor(s.mode, m)?,
        };
        let mut cfg = ClientConfig::new(CLIENT_NAME);
        cfg.mode = s.mode;
        cfg.drive_consent = s.drive_consent;
        cfg.confirm = ConfirmPolicy::Ask;
        if let (Some(app), Some(binding)) = (private, real.target) {
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding,
                name: app.name,
            };
        }
        let mut client = Client::new(cfg, transport, real.backends);
        client.set_user_monitor(self.user_monitor(monitor));
        let sink = self.sink.clone();
        client.set_observer(Box::new(move |step| sink(Event::Step(step))));
        client.start(Duration::from_secs(5))?;
        Ok(Live {
            client,
            settings: s,
            active: Vec::new(),
            asked: None,
            last_use: Instant::now(),
            last_frame: Instant::now(),
        })
    }

    /// The brain needs a few seconds after the app started it.
    fn reach(&self, url: &str) -> Result<WsTransport, String> {
        let until = Instant::now() + BRAIN_START;
        loop {
            match WsTransport::connect(url, Duration::from_secs(5)) {
                Err(_) if Instant::now() < until && !self.stop.load(SeqCst) => {
                    std::thread::sleep(Duration::from_millis(250));
                }
                done => return done,
            }
        }
    }

    /// The real monitor, plus the window's stop.
    fn user_monitor(&self, mut inner: monitor::ChannelMonitor) -> Box<dyn FnMut() -> Vec<UserEvent>> {
        let stop = self.stop.clone();
        Box::new(move || {
            let mut events = inner.drain();
            if stop.swap(false, SeqCst) {
                events.extend(monitor::stop_events(0.0));
            }
            events
        })
    }

    /// One round with the brain: frames out, messages in, the user's stop.
    fn turn(&mut self) -> Result<(), String> {
        let Some(l) = self.live.as_mut() else { return Ok(()) };
        let was_stopped = l.client.stopped();
        let takeovers = l.client.takeovers;
        if !was_stopped {
            l.client.poll_user()?;
        }
        if l.busy() && !l.client.stopped() && l.last_frame.elapsed() >= FRAME_EVERY {
            l.client.capture_once()?;
            l.last_frame = Instant::now();
        }
        let event = l.client.pump(Duration::from_millis(25))?;
        let stopped = !was_stopped && l.client.stopped();
        if stopped {
            l.active.clear();
            l.asked = None;
        }
        let took_over = l.client.takeovers > takeovers;
        // Local notes pile up in the session; the window keeps its own.
        l.client.log.clear();
        l.client.said.clear();
        l.client.labels.clear();
        l.client.results.clear();
        if l.busy() {
            l.last_use = Instant::now();
        }
        let idle = if l.settings.mode == Mode::Background {
            IDLE_PRIVATE
        } else {
            IDLE
        };
        let expired = l.last_use.elapsed() > idle;
        let shown = event.and_then(|e| translate(l, e));
        if stopped {
            self.emit(Event::Stopped);
        } else if took_over {
            self.emit(Event::TookOver);
        }
        if let Some(e) = shown {
            self.emit(e);
        }
        if expired {
            self.close();
        }
        Ok(())
    }
}

fn translate(l: &mut Live, e: BrainEvent) -> Option<Event> {
    Some(match e {
        BrainEvent::Label(x) => Event::Label(x.label),
        BrainEvent::Say(x) => Event::Say(x.text),
        BrainEvent::Error(x) => {
            l.asked = None;
            Event::Error(x.message)
        }
        BrainEvent::ConfirmRequest(r) => Event::Confirm {
            id: r.confirm_id,
            summary: r.summary,
            seconds: r.countdown_s,
        },
        BrainEvent::TaskUpdated(t) => {
            let id = t.task_id.to_string();
            l.active.retain(|a| *a != id);
            if matches!(t.state.as_str(), "active" | "queued") {
                l.active.push(id.clone());
            }
            l.asked = None;
            Event::Task {
                id,
                note: t.note().map(String::from),
                state: t.state,
                title: t.title,
            }
        }
        _ => return None,
    })
}
