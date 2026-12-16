//! What the user chose, in `~/.config/freefall/gui.json`. Keys are not here:
//! they live in the desktop's password store (`keys`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use freefall_client_core::protocol::Mode;
use serde::{Deserialize, Serialize};

pub struct Provider {
    pub name: &'static str,
    pub vendor: &'static str,
    /// The variable the brain reads its key from.
    pub key: Option<&'static str>,
    pub model: &'static str,
    /// Where to get a key, or what it needs instead.
    pub hint: &'static str,
}

/// The sign-ins of other programs first, then the macOS app's list and
/// defaults (BrainLaunch.swift).
pub const PROVIDERS: [Provider; 9] = [
    Provider {
        name: "Claude",
        vendor: "claude-code",
        key: None,
        model: "haiku",
        hint: "Uses your Claude Code sign-in and your plan. No API key.",
    },
    Provider {
        name: "ChatGPT",
        vendor: "chatgpt",
        key: None,
        model: "",
        hint: "Uses your Codex sign-in and your plan. No API key.",
    },
    Provider {
        name: "OpenRouter",
        vendor: "openrouter",
        key: Some("OPENROUTER_API_KEY"),
        model: "google/gemini-3.1-flash-lite",
        hint: "One key for many models: openrouter.ai/keys",
    },
    Provider {
        name: "OpenAI",
        vendor: "openai",
        key: Some("OPENAI_API_KEY"),
        model: "gpt-6-luna",
        hint: "Get a key: platform.openai.com/api-keys",
    },
    Provider {
        name: "Anthropic",
        vendor: "anthropic",
        key: Some("ANTHROPIC_API_KEY"),
        model: "claude-haiku-5-5",
        hint: "Get a key: console.anthropic.com/settings/keys",
    },
    Provider {
        name: "Gemini",
        vendor: "gemini",
        key: Some("GEMINI_API_KEY"),
        model: "gemini-3.1-flash-lite",
        hint: "Get a key: aistudio.google.com/apikey",
    },
    Provider {
        name: "DeepSeek",
        vendor: "deepseek",
        key: Some("DEEPSEEK_API_KEY"),
        model: "deepseek-flash",
        hint: "Get a key: platform.deepseek.com/api_keys",
    },
    Provider {
        name: "Ollama",
        vendor: "ollama",
        key: None,
        model: "qwen2.5vl:7b",
        hint: "Runs on this computer, needs no key. Ollama must be installed.",
    },
    Provider {
        name: "Demo",
        vendor: "fake",
        key: None,
        model: "demo",
        hint: "A fixed script to look around with: no key, no network, and it never clicks.",
    },
];

/// Speech models that run on this computer: id, name, download in MB.
pub const SPEECH: [(&str, &str, u32); 4] = [
    ("parakeet:v3", "Parakeet v3", 670),
    ("canary:180m-flash", "Canary Flash", 580),
    ("whisper:small", "Whisper Small", 250),
    ("whisper:turbo", "Whisper Turbo", 1100),
];
pub const MAX_BOOST: f32 = 36.0;

/// Speech to text at OpenAI, with the OpenAI key.
pub const SPEECH_CLOUD: &str = "openai:gpt-4o-mini-transcribe";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub provider: String,
    /// The model per provider, where the user changed it.
    pub models: BTreeMap<String, String>,
    pub mode: Mode,
    pub drive_consent: bool,
    /// "Full access": whole desktop, and no question before anything.
    pub full_access: bool,
    pub speech: String,
    /// ISO 639-1, "" to detect it.
    pub language: String,
    /// Push to talk: listen while the talk keys are down. Otherwise they
    /// switch listening on and off.
    pub hold_to_talk: bool,
    /// Moving the mouse or typing interrupts a running task.
    pub takeover: bool,
    /// Learn: keep facts about the user for later tasks.
    pub learn: bool,
    /// How much louder the microphone is made, in dB.
    pub mic_boost: f32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            provider: "Demo".into(),
            models: BTreeMap::new(),
            mode: Mode::DryRun,
            drive_consent: false,
            full_access: false,
            speech: SPEECH[0].0.into(),
            language: crate::i18n::locale_language(),
            hold_to_talk: false,
            takeover: true,
            learn: true,
            mic_boost: 0.0,
        }
    }
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("freefall/gui.json"))
}

impl Config {
    pub fn load() -> Config {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = path().ok_or("no home folder")?;
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        freefall_linux::write_private(&path, &text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn provider(&self) -> &'static Provider {
        PROVIDERS
            .iter()
            .find(|p| p.name == self.provider)
            .unwrap_or(&PROVIDERS[PROVIDERS.len() - 1])
    }

    pub fn model(&self) -> String {
        let p = self.provider();
        self.models
            .get(p.name)
            .filter(|m| !m.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| p.model.into())
    }

    /// Runs through another program the user is signed in with.
    pub fn plan(&self) -> bool {
        matches!(self.provider().vendor, "claude-code" | "chatgpt")
    }

    pub fn demo(&self) -> bool {
        self.provider().vendor == "fake"
    }

    /// The mode a request really gets: the demo's script would click blindly.
    pub fn effective_mode(&self) -> Mode {
        match self.mode {
            Mode::Background | Mode::Drive if self.demo() => Mode::DryRun,
            m => m,
        }
    }

    /// Full access counts only for the whole desktop.
    pub fn never_asks(&self) -> bool {
        self.full_access && self.effective_mode() == Mode::Drive
    }

    /// The boost as a factor: 6 dB is twice as loud.
    pub fn mic_gain(&self) -> f32 {
        10f32.powf(self.mic_boost.clamp(0.0, MAX_BOOST) / 20.0)
    }

    /// The keys the brain gets: the model's, and OpenAI's for speech at
    /// OpenAI and the safety check (an offline check runs without it).
    pub fn brain_keys(&self) -> Vec<&'static str> {
        let mut keys: Vec<&str> = self.provider().key.into_iter().collect();
        if !self.demo() && !keys.contains(&"OPENAI_API_KEY") {
            keys.push("OPENAI_API_KEY");
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_never_acts_and_old_files_load() {
        let mut c: Config = serde_json::from_str(r#"{"provider":"Demo","mode":"drive","gone":1}"#).unwrap();
        assert_eq!(c.effective_mode(), Mode::DryRun);
        assert!(c.brain_keys().is_empty());
        c.provider = "Anthropic".into();
        assert_eq!(c.effective_mode(), Mode::Drive);
        assert_eq!(c.model(), "claude-haiku-5-5");
        assert_eq!(c.brain_keys(), ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"]);
        c.models.insert("Anthropic".into(), "claude-opus-5-5".into());
        assert_eq!(c.model(), "claude-opus-5-5");
        c.provider = "Claude".into();
        assert!(c.plan());
        assert_eq!(c.model(), "haiku");
        assert!(!c.never_asks() && c.mic_gain() == 1.0, "only when chosen");
        c.full_access = true;
        assert!(c.never_asks());
        c.mode = Mode::Background;
        assert!(!c.never_asks());
        c.mic_boost = 20.0;
        assert!((c.mic_gain() - 10.0).abs() < 0.01);
        c.provider = "Unknown".into();
        assert!(c.demo());
    }
}
