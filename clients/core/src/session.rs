//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.1".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// Full access: the brain asks nothing before risky actions. Its deny
    /// rules and the user's stop stay.
    pub never_ask: bool,
    /// Moving the mouse or typing interrupts the agent. Esc twice stops it
    /// either way.
    pub takeover: bool,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            never_ask: false,
            takeover: true,
            platform: platform_of(client_name).map(str::to_string),
        }
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// One command as it runs, for the client's UI (never sent anywhere).
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// About to run. `at` is where a pixel or element line acts (global points).
    Start {
        line: String,
        at: Option<(f64, f64)>,
    },
    End {
        line: String,
        error: Option<String>,
    },
}

/// Hears every command before and after it runs.
pub type StepObserver = Box<dyn FnMut(Step)>;

/// After a click on "Allow" the mouse is still on its way somewhere.
const AFTER_ANSWER: Duration = Duration::from_millis(1200);
const INTERRUPTED: &str = "bad_command: interrupted by the user";
const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;
/// No question stays open longer than this, whatever the brain asks for.
const MAX_CONFIRM: Duration = Duration::from_secs(600);

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    in_flight: Vec<String>,
    stopped: bool,
    /// How often the user took over (moved the mouse, typed) while it acted.
    pub takeovers: u32,
    /// The running task has acted: until it ends, also while the model
    /// thinks, the user's hand on the mouse or keyboard takes over.
    acting: bool,
    /// The user took over: commands that were on their way are refused until
    /// the brain has ended the task, or the user asks for something new.
    yielded: bool,
    /// The user just answered a question, so their hand is still moving.
    answered: Option<Instant>,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    observer: Option<StepObserver>,
    /// Open questions (`ConfirmPolicy::Ask`) and when each one expires.
    confirms: Vec<(ConfirmRequest, Instant)>,
    audio_seq: u32,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            in_flight: Vec::new(),
            stopped: false,
            takeovers: 0,
            acting: false,
            yielded: false,
            answered: None,
            monitor: None,
            observer: None,
            confirms: Vec::new(),
            audio_seq: 0,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// The user asks for something new after a stop: the same session goes on.
    /// Only ever call it for the user's own new request.
    pub fn resume(&mut self) {
        self.stopped = false;
        self.acting = false;
        self.answered = None;
        self.arbiter = InputArbiter::new();
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        let create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays: self.b.capture.displays(),
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            confirmations: self.cfg.never_ask.then_some(false),
            platform: self.cfg.platform.clone(),
        };
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(BrainEvent::SessionCreated(c)) = self.pump(deadline - Instant::now())? {
                return Ok(c);
            }
        }
        Err("no session.created from the brain".into())
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.yielded = false;
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    /// Push to talk: one chunk of PCM16 24 kHz mono. The brain turns it into
    /// text and starts the task after [`Self::end_audio`].
    pub fn send_audio(&mut self, pcm: &[u8]) -> Result<(), String> {
        if self.stopped || pcm.is_empty() {
            return Ok(());
        }
        self.audio_seq += 1;
        let frame = media::encode(MediaKind::AudioIn, self.now(), self.audio_seq, pcm);
        self.t.send_binary(frame)
    }

    pub fn end_audio(&mut self) -> Result<(), String> {
        self.yielded = false;
        self.send(ev::INPUT_AUDIO_END, &json!({}))
    }

    /// Hear every command before and after it runs.
    pub fn set_observer(&mut self, observer: StepObserver) {
        self.observer = Some(observer);
    }

    /// The questions waiting for the user (`ConfirmPolicy::Ask`).
    pub fn open_confirms(&mut self) -> Vec<ConfirmRequest> {
        let now = Instant::now();
        self.confirms.retain(|(_, until)| *until > now);
        self.confirms.iter().map(|(r, _)| r.clone()).collect()
    }

    /// The user's answer. False when the question is gone (answered, expired).
    pub fn reply_confirm(&mut self, confirm_id: &str, approved: bool) -> Result<bool, String> {
        if !self.open_confirms().iter().any(|r| r.confirm_id == confirm_id) {
            return Ok(false);
        }
        self.confirms.retain(|(r, _)| r.confirm_id != confirm_id);
        self.answered = Some(Instant::now());
        let approved = approved && !self.stopped;
        self.send_confirm(confirm_id, approved)?;
        Ok(true)
    }

    fn send_confirm(&mut self, confirm_id: &str, approved: bool) -> Result<(), String> {
        self.send(
            ev::CONFIRM_REPLY,
            &ConfirmReply {
                confirm_id: confirm_id.to_string(),
                approved,
            },
        )
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size)?;
        let (elements, truncated) = privacy::element_table(&tree, target, size);
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let text = match self.t.recv(timeout)? {
            None | Some(Incoming::Binary(_)) => return Ok(None), // agent voice: not in this skeleton
            Some(Incoming::Closed) => return Err("brain closed the session".into()),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => self.labels.push(l.label.clone()),
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                let mut results: Vec<CommandResult> = Vec::new();
                for (i, cmd) in c.cmds.iter().enumerate() {
                    // In flight: this command and the ones after it.
                    self.in_flight = c.cmds[i..].iter().map(|c| c.cmd_id.clone()).collect();
                    // The user moves first: a takeover or Esc twice since the
                    // last command NACKs the rest, which then never run.
                    if self.poll_user()? != Decision::Ignore {
                        results.extend(self.interrupted(&c.cmds[i..]));
                        break;
                    }
                    let takeovers = self.takeovers;
                    results.push(self.execute(cmd));
                    if self.takeovers != takeovers {
                        // Taken over in the middle of a wait.
                        results.extend(self.interrupted(&c.cmds[i + 1..]));
                        break;
                    }
                }
                self.in_flight.clear();
                self.results.extend(results.iter().cloned());
                self.send(ev::COMMAND_RESULTS, &CommandResults { results })?;
            }
            BrainEvent::ConfirmRequest(r) if self.cfg.confirm == ConfirmPolicy::Ask && !self.stopped => {
                let wait = Duration::try_from_secs_f64(r.countdown_s)
                    .unwrap_or_default()
                    .min(MAX_CONFIRM);
                self.confirms.push((r.clone(), Instant::now() + wait));
            }
            BrainEvent::ConfirmRequest(r) => {
                let approved = self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped;
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send_confirm(&r.confirm_id, approved)?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            // A question belongs to its task: it ends with it.
            BrainEvent::TaskUpdated(t) if matches!(t.state.as_str(), "done" | "stopped") => {
                self.confirms.clear();
                self.acting = false;
                self.yielded = false;
            }
            BrainEvent::TaskUpdated(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// Results for commands the user's takeover kept from running.
    fn interrupted(&self, cmds: &[WireCommand]) -> Vec<CommandResult> {
        let at = self.now();
        cmds.iter()
            .map(|c| CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(INTERRUPTED.into()),
                observed: None,
            })
            .collect()
    }

    /// `wait MS`: give the app time, and keep watching for the user.
    fn wait(&mut self, ms: u64) -> Result<Value, String> {
        let end = Instant::now() + Duration::from_millis(ms);
        loop {
            if self.poll_user()? != Decision::Ignore {
                return Err(INTERRUPTED.into());
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(json!({ "via": "noop" }));
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        if self.observer.is_some() {
            let at = self.point_of(c);
            self.observe(Step::Start {
                line: c.line.clone(),
                at,
            });
        }
        let outcome = self.run(c);
        if self.observer.is_some() {
            self.observe(Step::End {
                line: c.line.clone(),
                error: outcome.as_ref().err().cloned(),
            });
        }
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn observe(&mut self, step: Step) {
        if let Some(o) = self.observer.as_mut() {
            o(step);
        }
    }

    /// Where a line acts, in global points: its first pointer position, or
    /// the middle of its element.
    fn point_of(&self, c: &WireCommand) -> Option<(f64, f64)> {
        let line = lines::parse(&c.line).ok()?;
        if let Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } = &line {
            let r = c.element.as_ref()?;
            let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table)?;
            let el = table.iter().find(|e| e.n == Some(*n))?;
            let (_, m) = self.frames.back()?;
            return m.to_global(el.x + el.w / 2, el.y + el.h / 2).ok();
        }
        let seq = c.frame_seq.or(c.seq)?;
        let (_, m) = self.frames.iter().find(|(s, _)| *s == seq)?;
        plan::plan(&line, m).ok()?.into_iter().find_map(|e| match e {
            plan::PlannedEvent::MouseMove { x, y } => Some((x, y)),
            _ => None,
        })
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if self.yielded {
            return Err(INTERRUPTED.into());
        }
        if !self.open_confirms().is_empty() {
            return Err("bad_command: waiting for the user's answer".into());
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if let Line::Wait { ms } = line
            && !self.cfg.mode.posts_nothing()
        {
            return self.wait(ms);
        }
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        self.acting = true;
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it; a client whose
    /// input backend has no launcher says so instead of acknowledging it.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        self.b.input.open(name)?;
        Ok(json!({ "via": "noop", "opened": name }))
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there), and not when the
    /// user switched it off. Esc twice applies in every mode. Both let go of
    /// whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = self.cfg.takeover && !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let answering = !self.open_confirms().is_empty() || self.answered.is_some_and(|t| t.elapsed() < AFTER_ANSWER);
        let busy =
            interrupts && !answering && (self.acting || !self.in_flight.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => {
                self.takeovers += 1;
                self.acting = false;
                self.yielded = true;
                NackScope::UserInput
            }
            Decision::KillAll => {
                self.stopped = true;
                self.acting = false;
                self.confirms.clear();
                NackScope::Escape
            }
        };
        let released = self.release_input();
        let nack = InputNack {
            scope,
            cmd_ids: self.in_flight.clone(),
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
        };
        self.send(ev::CLIENT_STATE, &state)
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}
