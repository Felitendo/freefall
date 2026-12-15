//! The settings look: raised cards of rows under muted labels, on rune-kit
//! and the OpenCode theme.

use rune::{Color, El, TextStyle, col, el, row, text};
use rune_kit::{Kit, Select, Switch};

use crate::ui::Ui;

pub const DESCRIPTION: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0);
pub const GUTTER: f32 = 32.0;
pub const ROW_PX: f32 = 16.0;

#[derive(Clone, Copy)]
pub struct Paint {
    pub k: &'static Kit,
    pub hair: f32,
}

impl Paint {
    pub fn new(dark: bool, scale: f32) -> Self {
        Paint {
            k: rune_theme_opencode::kit(dark),
            hair: 1.0 / scale.max(1.0),
        }
    }
    pub fn text(self) -> Color {
        self.k.c.text_base
    }
    pub fn muted(self) -> Color {
        self.k.c.text_muted
    }
    pub fn faint(self) -> Color {
        self.k.c.text_faint
    }
}

pub fn page(key: &str) -> El {
    col().key(key).px(GUTTER - ROW_PX).pb(GUTTER).gap(24.0)
}

/// A titled card of rows.
pub fn section(p: Paint, key: &str, title: &str, rows: Vec<El>) -> El {
    let label = text(title)
        .key("header")
        .role("heading")
        .level(2)
        .font(p.k.ty.ui_medium.lh(16.0))
        .color(p.muted());
    col()
        .key(key)
        .gap(8.0)
        .child(label.mx(ROW_PX))
        .child(card(p, "card", rows))
}

/// A raised surface with hairlines between its rows.
pub fn card(p: Paint, key: &str, rows: Vec<El>) -> El {
    let mut c = col().key(key).fill(p.k.c.bg_base).radius(p.k.radius.lg);
    for s in &p.k.elevation.raised {
        c = c.box_shadow(*s);
    }
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            c = c.child(
                el().key(format!("sep{i}"))
                    .h(p.hair)
                    .mx(ROW_PX)
                    .fill(p.k.c.border_muted)
                    .a11y_hidden(),
            );
        }
        c = c.child(r);
    }
    c
}

/// Title and description on the left, the control on the right.
pub fn setting_row(p: Paint, key: &str, title: &str, description: Option<&str>, control: El) -> El {
    let copy = col()
        .key("copy")
        .grow(1.0)
        .shrink()
        .gap(2.0)
        .child(
            text(title)
                .key("title")
                .font(p.k.ty.ui)
                .color(p.text())
                .wrap()
                .a11y_hidden(),
        )
        .children(description.map(|d| {
            text(d)
                .key("description")
                .font(DESCRIPTION)
                .color(p.muted())
                .wrap()
                .a11y_hidden()
        }));
    let r = row()
        .key(key)
        .label(title)
        .min_h(48.0)
        .px(ROW_PX)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .child(copy)
        .child(control);
    match description {
        Some(d) => r.description(d),
        None => r,
    }
}

/// A row that is a switch as a whole.
pub fn toggle_row(p: Paint, key: &str, title: &str, description: &str, on: bool, f: fn(&mut Ui)) -> El {
    let switch = Switch::new(on).build(p.k).key("switch").focusable(false).a11y_hidden();
    setting_row(p, key, title, Some(description), switch)
        .role("switch")
        .checked(on)
        .focusable(true)
        .focus_ring(2.0, -2.0, p.k.c.border_focus)
        .on_press(f)
}

/// Choices as (value, label); `set` gets the chosen value.
pub struct Choice<'a> {
    pub key: &'static str,
    pub label: &'a str,
    pub width: f32,
    pub current: &'a str,
    pub choices: Vec<(String, String)>,
    pub set: fn(&mut Ui, &str),
}

pub fn select(ui: &Ui, p: Paint, layer: &mut Vec<El>, c: Choice) -> El {
    let labels: Vec<String> = c.choices.iter().map(|(_, l)| l.clone()).collect();
    let shown = c.choices.iter().find(|(v, _)| v == c.current).map(|(_, l)| l.clone());
    let (key, choices, set) = (c.key, c.choices, c.set);
    let longest = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
    let select = Select::new(format!("{key}-select"), &labels)
        .current(shown.as_deref())
        .placeholder(c.label)
        .label(c.label)
        .width(c.width)
        .open(ui.open == Some(key))
        .on_toggle(move |s: &mut Ui| s.open = if s.open == Some(key) { None } else { Some(key) })
        .on_close(|s: &mut Ui| s.open = None)
        .on_choose(move |s: &mut Ui, label: &str, _| {
            s.open = None;
            if let Some((v, _)) = choices.iter().find(|(_, l)| l == label) {
                set(s, v);
            }
        })
        .build(p.k, layer);
    // The kit's menu does not grow for its labels.
    if ui.open == Some(key)
        && let Some(menu) = layer.pop()
    {
        layer.push(menu.min_w((longest * 8.0 + 56.0).clamp(160.0, 368.0)));
    }
    select
}
