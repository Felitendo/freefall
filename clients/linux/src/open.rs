//! `open "Firefox"`: start an app by the name the user sees, or open one of
//! their folders. Only installed apps (desktop files) and the XDG folders:
//! never a path, a command line or a URL from the model.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The parts of a desktop file that matter here.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entry {
    /// File name without `.desktop`.
    pub id: String,
    /// `Name` and every translation of it, then `GenericName`s.
    pub names: Vec<String>,
    pub generic: Vec<String>,
    pub hidden: bool,
}

pub fn parse_entry(id: &str, text: &str) -> Option<Entry> {
    let mut e = Entry {
        id: id.to_string(),
        ..Default::default()
    };
    let mut inside = false;
    let mut app = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| inside) else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key.split('[').next().unwrap_or(key) {
            "Type" => app = value == "Application",
            "Name" => e.names.push(value.to_string()),
            "GenericName" => e.generic.push(value.to_string()),
            "NoDisplay" | "Hidden" if value == "true" => e.hidden = true,
            _ => {}
        }
    }
    (app && !e.names.is_empty()).then_some(e)
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The entry `name` means: its exact name first, then its file name, then its
/// kind ("web browser"), then the one app whose name starts with it.
pub fn pick<'a>(name: &str, entries: &'a [Entry]) -> Option<&'a Entry> {
    let q = norm(name);
    if q.is_empty() {
        return None;
    }
    let shown = || entries.iter().filter(|e| !e.hidden);
    let has = |list: &[String]| list.iter().any(|n| norm(n) == q);
    let stem = |e: &Entry| {
        let id = norm(&e.id);
        id == q || id.rsplit('.').next() == Some(q.as_str())
    };
    shown()
        .find(|e| has(&e.names))
        .or_else(|| shown().find(|e| stem(e)))
        .or_else(|| shown().find(|e| has(&e.generic)))
        .or_else(|| {
            let mut hits = shown().filter(|e| e.names.iter().any(|n| norm(n).starts_with(&q)));
            match (hits.next(), hits.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        })
}

/// The folder names the brain uses (English) as xdg-user-dir keys.
fn folder_key(name: &str) -> Option<&'static str> {
    Some(match norm(name).trim_end_matches(" folder") {
        "downloads" | "download" => "DOWNLOAD",
        "documents" => "DOCUMENTS",
        "desktop" => "DESKTOP",
        "pictures" => "PICTURES",
        "music" => "MUSIC",
        "videos" | "movies" => "VIDEOS",
        "home" => "HOME",
        _ => return None,
    })
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let user = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share:/var/lib/flatpak/exports/share".into());
    user.into_iter()
        .chain(system.split(':').map(PathBuf::from))
        .map(|d| d.join("applications"))
        .collect()
}

/// Every installed app; a user's copy of a desktop file hides the system's.
pub fn installed() -> Vec<(Entry, PathBuf)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for dir in data_dirs() {
        collect(&dir, "", &mut seen, &mut out);
    }
    out
}

fn collect(dir: &Path, prefix: &str, seen: &mut BTreeSet<String>, out: &mut Vec<(Entry, PathBuf)>) {
    let Ok(list) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = list.flatten().map(|f| f.path()).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.is_dir() && prefix.len() < 64 {
            collect(&path, &format!("{prefix}{name}-"), seen, out);
        } else if let Some(stem) = name.strip_suffix(".desktop") {
            let id = format!("{prefix}{stem}");
            if seen.insert(id.clone())
                && let Some(e) = std::fs::read_to_string(&path).ok().and_then(|t| parse_entry(&id, &t))
            {
                out.push((e, path));
            }
        }
    }
}

/// Start `cmd` on its own: not our child to wait for, no output in our log.
fn start(cmd: &mut Command) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("bad_command: cannot open it: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn open(name: &str) -> Result<(), String> {
    if let Some(key) = folder_key(name) {
        let dir = match key {
            "HOME" => std::env::var("HOME").ok(),
            _ => Command::new("xdg-user-dir")
                .arg(key)
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok()),
        };
        let dir = dir.map(|d| d.trim().to_string()).filter(|d| Path::new(d).is_dir());
        return start(Command::new("xdg-open").arg(dir.ok_or("bad_command: that folder does not exist")?));
    }
    let apps = installed();
    let entries: Vec<Entry> = apps.iter().map(|(e, _)| e.clone()).collect();
    let hit = pick(name, &entries).ok_or_else(|| format!("bad_command: no installed app is called {name:?}"))?;
    let (_, path) = apps
        .iter()
        .find(|(e, _)| e.id == hit.id)
        .ok_or("bad_command: app not found")?;
    start(Command::new("gio").arg("launch").arg(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: &str, names: &[&str], generic: &[&str]) -> Entry {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        Entry {
            id: id.into(),
            names: own(names),
            generic: own(generic),
            hidden: false,
        }
    }

    #[test]
    fn reads_names_in_every_language() {
        let text = "[Desktop Entry]\nType=Application\nName=Files\nName[xx]=Other\nGenericName=File Manager\nExec=x\n[Desktop Action new]\nName=New window\n";
        let got = parse_entry("org.kde.dolphin", text).unwrap();
        assert_eq!(got.names, ["Files", "Other"]);
        assert_eq!(got.generic, ["File Manager"]);
        assert!(!got.hidden);
        assert!(parse_entry("x", "[Desktop Entry]\nType=Link\nName=Web\n").is_none());
        let hidden = "[Desktop Entry]\nType=Application\nName=X\nNoDisplay=true\n";
        assert!(parse_entry("x", hidden).unwrap().hidden);
    }

    #[test]
    fn picks_the_app_the_user_means() {
        let mut secret = e("secret", &["Secret"], &[]);
        secret.hidden = true;
        let list = [
            e("firefox", &["Firefox"], &["Web Browser"]),
            e("firefox-dev", &["Firefox Developer Edition"], &[]),
            e("org.kde.kate", &["Kate"], &["Advanced Text Editor"]),
            e("kwrite", &["KWrite"], &["Text Editor"]),
            secret,
        ];
        let id = |q: &str| pick(q, &list).map(|e| e.id.as_str());
        assert_eq!(id("firefox"), Some("firefox"));
        assert_eq!(id(" KATE "), Some("org.kde.kate"));
        assert_eq!(id("web browser"), Some("firefox"));
        assert_eq!(id("firefox dev"), Some("firefox-dev"));
        assert_eq!(id("k"), None, "two apps start with it");
        assert_eq!(id("secret"), None);
        assert_eq!(id(""), None);
        assert_eq!(id("/bin/sh"), None);
        assert_eq!(folder_key("Downloads folder"), Some("DOWNLOAD"));
        assert_eq!(folder_key("/etc"), None);
    }
}
