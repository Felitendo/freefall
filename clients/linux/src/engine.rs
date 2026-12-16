//! The client as one background thread for a graphical app: it holds the
//! session with the brain, the microphone and the user's stop, and reports
//! everything as [`Event`]s. The window only sends [`Cmd`]s and draws.
//!
//! - One session at a time, opened for the first request and closed after a
//!   while without one, so the screen is shared only around a task.
//! - Hands-free talk: while it is on, the microphone is open and every
//!   sentence goes to the brain when the user pauses. Silence stays here.
//! - A stop is a flag the session checks before every command, so it works
//!   while a batch runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::safety::{ConfirmPolicy, UserEvent};
use freefall_client_core::session::Step;
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};

use crate::mic::{self, Mic};
use crate::vad::{self, Heard, Vad};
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
    /// Full access: no questions before risky actions.
    pub never_ask: bool,
    /// The user's mouse and keyboard interrupt a running task.
    pub takeover: bool,
    /// The app has a stop shortcut the desktop bound to real keys.
    pub stop_shortcut: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Settings(Settings),
    Ask(String),
    /// Hands-free talk on or off.
    Talk(bool),
    /// Push to talk: the microphone is open until `LetGo`, and all of it is
    /// one request. `Talk(false)` throws it away.
    Hold,
    /// The keys went up at this time.
    LetGo(Instant),
    /// The microphone only for the window's meter: nothing leaves this thread.
    TestMic(bool),
    /// How many times louder than it comes in.
    Gain(f32),
    Confirm {
        id: String,
        approved: bool,
    },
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
    /// A sentence went to the brain.
    Heard,
    /// It was no request: noise, or a word like "mhm".
    Unheard,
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
                    gain: 1.0,
                }
                .run()
            })
            .expect("the engine thread starts");
        Engine { tx, stop }
    }

    pub fn send(&self, cmd: Cmd) {
        // A new request is the user's word that a stop is over.
        if matches!(cmd, Cmd::Ask(_) | Cmd::Talk(true) | Cmd::Hold) {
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
    vad: Vad,
    /// False for a test of the microphone.
    sending: bool,
    /// Push to talk; none while the pauses decide what a sentence is.
    held: Option<Held>,
    /// The last one the window got.
    level: f32,
}

impl Talk {
    /// Forget what is being said; the microphone stays open.
    fn forget(&mut self) {
        self.vad.drop_utterance();
        if let Some(h) = self.held.as_mut() {
            *h = Held::new(h.until);
        }
    }
}

/// People let go of the keys while the last sound is still on its way.
const TAIL: Duration = Duration::from_millis(250);
/// Keys held for less are a slip.
const TAP_S: f32 = 0.3;

/// What was said since the talk keys went down.
struct Held {
    pcm: Vec<u8>,
    since: Instant,
    /// Where it ends, once the keys are up.
    until: Option<Instant>,
}

impl Held {
    fn new(until: Option<Instant>) -> Held {
        Held {
            pcm: Vec::new(),
            since: Instant::now(),
            until,
        }
    }

    fn over(&self) -> bool {
        self.until.is_some_and(|t| Instant::now() >= t) || mic::seconds(self.pcm.len()) >= vad::MAX_S
    }

    /// The recording without what came in after the keys went up, which is
    /// more than the tail when opening the session took a while.
    fn recording(mut self) -> Option<Vec<u8>> {
        if let Some(until) = self.until {
            let held = until.saturating_duration_since(self.since);
            if held < TAIL + Duration::from_secs_f32(TAP_S) {
                return None;
            }
            self.pcm.truncate((held.as_secs_f64() * mic::RATE as f64) as usize * 2);
        }
        (mic::seconds(self.pcm.len()) >= TAP_S).then_some(self.pcm)
    }
}

struct Worker {
    rx: Receiver<Cmd>,
    stop: Arc<AtomicBool>,
    sink: Sink,
    open: Open,
    settings: Option<Settings>,
    live: Option<Live>,
    talk: Option<Talk>,
    gain: f32,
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
                // Only who may interrupt changes at once: the brain has no part in it.
                if let Some(l) = self.live.as_mut() {
                    l.client.cfg.takeover = s.takeover;
                    l.settings.takeover = s.takeover;
                }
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
            Cmd::Talk(on) => self.talk(on),
            Cmd::Hold => self.hold(),
            Cmd::LetGo(at) => {
                if let Some(h) = self.talk.as_mut().and_then(|t| t.held.as_mut()) {
                    h.until = Some(at + TAIL);
                }
            }
            Cmd::TestMic(true) if self.talk.is_none() => {
                let opened = self.open_mic(false, None);
                self.report(opened);
            }
            Cmd::TestMic(false) if !self.talking() => self.hang_up(),
            Cmd::TestMic(_) => {}
            Cmd::Gain(gain) => self.gain = gain.clamp(1.0, 100.0),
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

    /// Hands-free: the microphone stays open and every sentence goes out when
    /// the user pauses, also while a task runs.
    fn talk(&mut self, on: bool) {
        if !on {
            self.hang_up();
        } else if !self.talking() {
            self.talk = None; // a test of the microphone
            // First the microphone: what is said while the session opens waits there.
            let opened = self.open_mic(true, None).and_then(|_| self.connected().map(|_| ()));
            if opened.is_err() {
                self.hang_up();
            }
            self.report(opened);
        }
    }

    /// Push to talk: everything until the keys go up is one request.
    fn hold(&mut self) {
        self.send_held(); // the keys came down again within the tail
        self.talk = None;
        // Held keys would turn what the agent types into shortcuts, and the
        // new request takes the place of the running one anyway.
        let ended = match self.live.as_mut() {
            Some(l) if l.busy() && l.settings.mode == Mode::Drive => {
                l.active.clear();
                l.asked = None;
                monitor::stop_events(0.0)
                    .into_iter()
                    .try_for_each(|e| l.client.on_user_event(e).map(|_| ()))
            }
            _ => Ok(()),
        };
        // An open session resumes only with the request itself.
        let opened = ended
            .and_then(|_| self.open_mic(true, Some(Held::new(None))))
            .and_then(|_| match self.live {
                Some(_) if !self.outdated() => Ok(()),
                _ => self.connected().map(|_| ()),
            });
        if opened.is_err() {
            self.hang_up();
        }
        self.report(opened);
    }

    /// Send what push to talk recorded, and close the microphone.
    fn send_held(&mut self) {
        let Some(h) = self.talk.take_if(|t| t.held.is_some()).and_then(|t| t.held) else {
            return;
        };
        if h.until.is_none() {
            self.emit(Event::Recording(false)); // too long; the window does not know yet
        }
        match h.recording() {
            Some(pcm) => self.say(&pcm),
            None => self.emit(Event::Unheard),
        }
    }

    fn say(&mut self, pcm: &[u8]) {
        let sent = self.send_speech(pcm);
        if sent.is_ok() {
            self.emit(Event::Heard);
        }
        self.report(sent);
    }

    fn open_mic(&mut self, sending: bool, held: Option<Held>) -> Result<(), String> {
        self.talk = Some(Talk {
            mic: Mic::start()?,
            vad: Vad::default(),
            sending,
            held,
            level: 0.0,
        });
        self.emit(Event::Recording(true));
        Ok(())
    }

    fn talking(&self) -> bool {
        self.talk.as_ref().is_some_and(|t| t.sending)
    }

    fn hang_up(&mut self) {
        if self.talk.take().is_some() {
            self.emit(Event::Recording(false));
        }
    }

    /// Follow what the microphone hears.
    fn listen(&mut self) {
        let Some(t) = self.talk.as_mut() else { return };
        // With a session open, the stop reaches it and `turn` in one go.
        if self.live.is_none() && self.stop.swap(false, SeqCst) {
            t.forget();
        }
        let mut said = Vec::new();
        let mut level = None;
        let gone = loop {
            match t.mic.chunks.try_recv() {
                Ok(mut chunk) => {
                    mic::amplify(&mut chunk, self.gain);
                    level = Some(mic::level(&chunk));
                    if let Some(h) = t.held.as_mut() {
                        h.pcm.extend_from_slice(&chunk);
                    } else if t.sending
                        && let Some(Heard::End(pcm)) = t.vad.feed(&chunk)
                    {
                        said.push(pcm);
                    }
                }
                Err(e) => break e == TryRecvError::Disconnected,
            }
        };
        let over = t.held.as_ref().is_some_and(Held::over);
        let level = level.filter(|l| (l - t.level).abs() > 0.02);
        if let Some(l) = level {
            t.level = l;
            self.emit(Event::Level(l));
        }
        for pcm in said {
            self.say(&pcm);
        }
        if over {
            self.send_held();
        } else if gone {
            self.hang_up();
            self.emit(Event::Error("the microphone went away".into()));
        }
    }

    fn send_speech(&mut self, pcm: &[u8]) -> Result<(), String> {
        let l = self.connected()?;
        l.client.capture_once()?;
        for chunk in pcm.chunks(32 * 1024) {
            l.client.send_audio(chunk)?;
        }
        l.client.end_audio()?;
        l.asked = Some(Instant::now());
        Ok(())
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
        cfg.never_ask = s.never_ask;
        cfg.takeover = s.takeover;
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
        let talking = self.talking();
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
            if let Some(t) = self.talk.as_mut() {
                t.forget();
            }
        }
        let took_over = l.client.takeovers > takeovers;
        // Local notes pile up in the session; the window keeps its own.
        l.client.log.clear();
        l.client.said.clear();
        l.client.labels.clear();
        l.client.results.clear();
        // A conversation keeps its session, and with it what was said before.
        if l.busy() || talking {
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
            if x.code == "audio_empty" {
                return Some(Event::Unheard);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn held(recorded_s: f32, keys_s: Option<f32>) -> Option<f32> {
        let mut h = Held::new(None);
        h.until = keys_s.map(|s| h.since + Duration::from_secs_f32(s) + TAIL);
        h.pcm = vec![0; (recorded_s * mic::RATE as f32) as usize * 2];
        h.recording().map(|pcm| mic::seconds(pcm.len()))
    }

    #[test]
    fn a_held_request_ends_where_the_keys_went_up() {
        assert_eq!(held(2.0, Some(2.0)), Some(2.0), "never longer than it is");
        let cut = held(9.0, Some(2.0)).unwrap();
        assert!((cut - 2.25).abs() < 0.01, "{cut}");
        assert_eq!(held(5.0, Some(0.1)), None, "a slip");
        assert_eq!(held(0.1, Some(2.0)), None, "the microphone gave nothing");
        assert_eq!(held(vad::MAX_S, None), Some(vad::MAX_S));
    }

    #[test]
    fn a_stop_forgets_what_was_said_and_keeps_recording() {
        let mut h = Held::new(None);
        assert!(!h.over());
        h.pcm = vec![0; (vad::MAX_S * mic::RATE as f32) as usize * 2];
        assert!(h.over(), "keys that never come up");
        h = Held::new(h.until);
        assert!(!h.over() && h.pcm.is_empty());
        h.until = Some(Instant::now());
        assert!(h.over());
    }
}
