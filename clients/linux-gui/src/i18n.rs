//! The window's language: the desktop's, where there is a translation.
//! Strings are keyed by their English text, so a missing one shows in English.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

static LANGUAGE: LazyLock<RwLock<String>> = LazyLock::new(|| RwLock::new(locale_language()));
static GERMAN: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| crate::strings_de::STRINGS.iter().copied().collect());

/// "de_DE.UTF-8" is "de"; "C" and nothing are "en".
pub fn locale_language() -> String {
    let value = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty());
    let code: String = value
        .unwrap_or_default()
        .chars()
        .take_while(|c| c.is_ascii_lowercase())
        .collect();
    if code.len() == 2 { code } else { "en".into() }
}

#[cfg(test)]
pub fn set_language(code: &str) {
    if let Ok(mut l) = LANGUAGE.write() {
        *l = code.to_string();
    }
}

pub fn t(text: &'static str) -> &'static str {
    let german = LANGUAGE.read().is_ok_and(|l| *l == "de");
    if german {
        GERMAN.get(text).copied().unwrap_or(text)
    } else {
        text
    }
}

/// `t` with `{}` replaced.
pub fn tf(text: &'static str, arg: &str) -> String {
    t(text).replacen("{}", arg, 1)
}

#[cfg(test)]
mod tests {
    /// Every string the window shows has a translation, and none is left over.
    #[test]
    fn the_catalogue_matches_the_code() {
        let mut used = std::collections::BTreeSet::new();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for file in std::fs::read_dir(dir).unwrap().flatten() {
            let name = file.file_name().into_string().unwrap();
            if name == "strings_de.rs" || name == "i18n.rs" {
                continue;
            }
            let text = std::fs::read_to_string(file.path()).unwrap();
            // rustfmt may put the text on the next line.
            let text: String = text
                .lines()
                .map(|l| l.trim_start())
                .collect::<Vec<_>>()
                .join("\n")
                .replace("(\n", "(");
            for start in ["t(\"", "tf(\"", "hint: \""] {
                for (i, _) in text.match_indices(start) {
                    let before = text[..i].chars().last();
                    if start != "hint: \"" && before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                        continue;
                    }
                    let rest = &text[i + start.len()..];
                    used.insert(rest[..rest.find('"').unwrap()].to_string());
                }
            }
        }
        let known: std::collections::BTreeSet<String> =
            crate::strings_de::STRINGS.iter().map(|(k, _)| k.to_string()).collect();
        assert_eq!(
            used.difference(&known).collect::<Vec<_>>(),
            Vec::<&String>::new(),
            "not translated"
        );
        assert_eq!(
            known.difference(&used).collect::<Vec<_>>(),
            Vec::<&String>::new(),
            "not used any more"
        );
    }
}
