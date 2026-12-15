//! What a command line does, in the user's words.

use freefall_client_core::lines::{self, Button, Line};

use crate::i18n::{t, tf};

fn key_name(k: &str) -> String {
    let name = match k.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "rightcontrol" => t("Ctrl"),
        "cmd" | "win" | "super" | "rightcmd" => "Meta",
        "alt" | "option" | "rightoption" => "Alt",
        "shift" | "rightshift" => t("Shift"),
        "return" | "enter" => "Enter",
        "escape" | "esc" => "Esc",
        "delete" | "backspace" => t("Backspace"),
        "forwarddelete" => t("Delete"),
        "space" => t("Space"),
        "tab" => "Tab",
        _ => {
            return if k.chars().count() == 1 {
                k.to_uppercase()
            } else {
                k.to_string()
            };
        }
    };
    name.to_string()
}

fn short(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match one.char_indices().nth(60) {
        Some((i, _)) => format!("{}…", &one[..i]),
        None => one,
    }
}

/// None for lines that do nothing on the screen.
pub fn describe(line: &str) -> Option<String> {
    Some(match lines::parse(line).ok()? {
        Line::NoInput { .. } => return None,
        Line::Click {
            button: Button::Right, ..
        } => t("Right click").into(),
        Line::Click { count: 2.., .. } | Line::Double { .. } => t("Double click").into(),
        Line::Click { .. } => t("Click").into(),
        Line::Move { .. } => t("Move the mouse").into(),
        Line::Drag { .. } => t("Drag").into(),
        Line::Scroll { .. } => t("Scroll").into(),
        Line::Type { text } | Line::TypeElement { text, .. } => tf("Type “{}”", &short(&text)),
        Line::Press { keys } => tf(
            "Press {}",
            &keys.iter().map(|k| key_name(k)).collect::<Vec<_>>().join("+"),
        ),
        Line::Hold { key } => tf("Hold {}", &key_name(&key)),
        Line::Release { key } => tf("Let go of {}", &key_name(&key)),
        Line::Wait { .. } => t("Wait").into(),
        Line::PressElement { .. } => t("Press a button").into(),
        Line::FocusElement { .. } => t("Go to a field").into(),
        Line::Open { target } => tf("Open {}", &short(&target)),
    })
}

/// A refused command's reason: the code goes, the sentence stays.
pub fn reason(error: &str) -> String {
    let known = match error {
        "stale_target" => t("that element is gone"),
        "no_frame_mapping" => t("the picture was too old"),
        "element_disabled" => t("that element is switched off"),
        "off_target_app" => t("this mode stays in one app"),
        _ => "",
    };
    if known.is_empty() {
        error.trim_start_matches("bad_command: ").to_string()
    } else {
        known.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_happens() {
        crate::i18n::set_language("en");
        assert_eq!(describe("click 10 20").unwrap(), "Click");
        assert_eq!(describe("press ctrl+shift+t").unwrap(), "Press Ctrl+Shift+T");
        assert_eq!(describe("type \"hi there\"").unwrap(), "Type “hi there”");
        assert_eq!(describe("open \"Firefox\"").unwrap(), "Open Firefox");
        assert_eq!(describe("say \"ok\""), None);
        assert_eq!(reason("bad_command: no"), "no");
    }
}
