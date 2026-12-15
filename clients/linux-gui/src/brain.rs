//! The brain: a Python process this app starts for itself, on a free local
//! port, with the chosen model's key in its environment only. It ends when
//! its stdin closes, so it never outlives this app, not even after a crash.

use std::collections::BTreeMap;
use std::fs::File;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use crate::config::{Config, SPEECH, SPEECH_CLOUD};
use crate::keys;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum State {
    #[default]
    Off,
    /// Launched, and where it will answer.
    Starting {
        url: String,
    },
    Ready {
        url: String,
    },
    Failed(String),
}

enum Cmd {
    Run(Box<Config>),
    Halt,
}

#[derive(Clone)]
pub struct Brain {
    tx: Sender<Cmd>,
}

/// Loading the speech model can take a while on a slow disk.
const START_TIMEOUT: Duration = Duration::from_secs(90);

/// Where the Python side lives: the checkout this binary was built from,
/// unless `FREEFALL_ROOT` says otherwise.
pub fn root() -> PathBuf {
    std::env::var_os("FREEFALL_ROOT").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap_or_default()
    })
}

pub fn cli() -> PathBuf {
    root().join(".venv/bin/freefall")
}

pub fn log_path() -> PathBuf {
    freefall_linux::state_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("brain.log")
}

/// `serve` arguments for these settings. Only known values reach the command
/// line, except the model name, which is one argument of its own.
fn arguments(c: &Config, port: u16) -> Vec<String> {
    let mut a: Vec<String> = ["serve", "--host", "127.0.0.1", "--port"].map(String::from).into();
    a.push(port.to_string());
    // The window talks hands-free, and Return needs no question.
    a.extend(["--conversation", "--allow-enter"].map(String::from));
    a.push(format!("--provider={}:{}", c.provider().vendor, c.model().trim()));
    if c.demo() {
        a.push("--decider=local".into());
    } else if c.learn {
        a.push("--memory".into());
    }
    if SPEECH.iter().any(|(id, ..)| *id == c.speech) || c.speech == SPEECH_CLOUD {
        a.push(format!("--stt={}", c.speech));
    }
    if c.language.len() == 2 && c.language.bytes().all(|b| b.is_ascii_lowercase()) {
        a.push(format!("--stt-language={}", c.language));
    }
    a
}

struct Running {
    child: Child,
    port: u16,
    since: Instant,
    ready: bool,
}

impl Running {
    fn url(&self) -> String {
        format!("ws://127.0.0.1:{}/v1/session", self.port)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.child.stdin.take()); // it ends by itself now
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn launch(c: &Config) -> Result<Running, String> {
    let cli = cli();
    if !cli.is_file() {
        return Err(format!(
            "{}: {}",
            crate::i18n::t("Freefall's Python part is missing"),
            cli.display()
        ));
    }
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_err(|e| e.to_string())?
        .port();
    let log = log_path();
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let out = File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(cli);
    // A folder of our own: the brain reads settings from where it runs.
    cmd.args(arguments(c, port))
        .current_dir(log.parent().unwrap_or(Path::new("/")))
        .stdin(Stdio::piped())
        .stdout(out)
        .stderr(err);
    cmd.env("FREEFALL_EXIT_WITH_APP", "1").env("PYTHONUNBUFFERED", "1");
    for k in c.brain_keys() {
        match keys::read(k) {
            Ok(Some(key)) => {
                cmd.env(k, key);
            }
            Ok(None) => {}
            // The model's own key must come; the other one is a bonus.
            Err(e) if c.provider().key == Some(k) && std::env::var_os(k).is_none() => {
                return Err(format!("{}: {e}", crate::i18n::t("The password store did not open")));
            }
            Err(_) => {}
        }
    }
    let child = cmd.spawn().map_err(|e| format!("{e}"))?;
    Ok(Running {
        child,
        port,
        since: Instant::now(),
        ready: false,
    })
}

/// The last thing the brain wrote that says something.
fn last_words() -> String {
    let text = std::fs::read_to_string(log_path()).unwrap_or_default();
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    line.chars().take(240).collect()
}

impl Brain {
    pub fn start(report: impl Fn(State) + Send + 'static) -> Brain {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("freefall-brain".into())
            .spawn(move || supervise(rx, report))
            .expect("the brain thread starts");
        Brain { tx }
    }

    /// Start it, or restart it with these settings.
    pub fn run(&self, c: &Config) {
        let _ = self.tx.send(Cmd::Run(Box::new(c.clone())));
    }

    pub fn halt(&self) {
        let _ = self.tx.send(Cmd::Halt);
    }
}

fn supervise(rx: Receiver<Cmd>, report: impl Fn(State)) {
    let mut running: Option<Running> = None;
    loop {
        let waiting = running.as_ref().is_some_and(|r| !r.ready);
        let wait = Duration::from_millis(if waiting { 100 } else { 1000 });
        match rx.recv_timeout(wait) {
            Ok(mut cmd) => {
                // Several changes in a row start it once.
                while let Ok(next) = rx.recv_timeout(Duration::from_millis(150)) {
                    cmd = next;
                }
                running = None; // ends the old one first
                match cmd {
                    Cmd::Halt => report(State::Off),
                    Cmd::Run(c) => match launch(&c) {
                        Ok(r) => {
                            report(State::Starting { url: r.url() });
                            running = Some(r);
                        }
                        Err(e) => report(State::Failed(e)),
                    },
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let Some(r) = running.as_mut() else { continue };
        if !matches!(r.child.try_wait(), Ok(None)) {
            running = None;
            report(State::Failed(last_words()));
        } else if !r.ready {
            let addr = SocketAddr::from(([127, 0, 0, 1], r.port));
            if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
                r.ready = true;
                report(State::Ready { url: r.url() });
            } else if r.since.elapsed() > START_TIMEOUT {
                running = None;
                report(State::Failed(last_words()));
            }
        }
    }
}

/// Download a speech model, reporting 0 to 1.
pub fn install_speech(id: &str, progress: impl Fn(f32)) -> Result<(), String> {
    use std::io::{BufRead, BufReader};
    let mut child = Command::new(cli())
        .args(["speech-model", "install", id])
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut last = String::new();
    for line in child
        .stdout
        .take()
        .into_iter()
        .flat_map(|o| BufReader::new(o).lines())
        .map_while(Result::ok)
    {
        match line.strip_prefix("progress ").and_then(|p| p.trim().parse().ok()) {
            Some(p) => progress(p),
            None if !line.trim().is_empty() => last = line,
            None => {}
        }
    }
    let ok = child.wait().map_err(|e| e.to_string())?.success();
    if ok { Ok(()) } else { Err(last) }
}

/// The speech models that are on this computer.
pub fn speech_ready() -> Vec<String> {
    let out = Command::new(cli())
        .args(["speech-model", "status"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let text = out
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| l.strip_suffix(" ready"))
        .map(|l| l.trim().to_string())
        .collect()
}

/// What Freefall learned, from the brain's own file.
#[derive(serde::Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Memory {
    pub facts: Vec<String>,
    /// The last requests.
    pub tasks: Vec<String>,
}

/// Read it; `change` forgets something first.
pub fn memory(change: &[&str]) -> Option<Memory> {
    let out = Command::new(cli())
        .args(["memory", "--json"])
        .args(change)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// The sign-ins that work without an API key: vendor to "ready",
/// "signed-out" or "missing".
pub fn plans() -> BTreeMap<String, String> {
    let out = Command::new(cli())
        .arg("plans")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let text = out
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(p, s)| (p.to_string(), s.trim().to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_values_reach_the_command_line() {
        let mut c = Config {
            speech: "--evil".into(),
            language: "d;".into(),
            ..Config::default()
        };
        let a = arguments(&c, 5);
        assert_eq!(
            a,
            [
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "5",
                "--conversation",
                "--allow-enter",
                "--provider=fake:demo",
                "--decider=local"
            ]
        );
        c.speech = "whisper:small".into();
        c.language = "fr".into();
        c.provider = "Ollama".into();
        c.models.insert("Ollama".into(), " x --host 0.0.0.0 ".into());
        let a = arguments(&c, 5);
        assert_eq!(
            &a[7..],
            [
                "--provider=ollama:x --host 0.0.0.0",
                "--memory",
                "--stt=whisper:small",
                "--stt-language=fr"
            ]
        );
    }
}
