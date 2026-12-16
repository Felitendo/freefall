//! The window: a sidebar of panes, and the pane in a framed panel.

use freefall_client_core::protocol::Mode;
use rune::{Cx, El, Icon, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, SegmentedControl, Slider, Spinner, TextInput};

use crate::brain;
use crate::config::MAX_BOOST;
use crate::controls::{Choice, GUTTER, Paint, ROW_PX, page, section, select, setting_row, toggle_row};
use crate::i18n::{t, tf};
use crate::icons;
use crate::ui::{Item, Pane, Ui};

pub fn view(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    let p = Paint::new(cx.system_dark(), cx.env().scale);
    let mut layer = Vec::new();
    let body = match ui.pane {
        Pane::Chat => chat(ui, p, &mut layer),
        Pane::Model => scrolling(model(ui, p, &mut layer)),
        Pane::Voice => scrolling(voice(ui, p, &mut layer)),
        Pane::Control => scrolling(control(ui, p)),
        Pane::Memory => scrolling(memory(ui, p)),
    };
    let panel = col()
        .key("panel")
        .role("main")
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .mt(8.0)
        .mr(8.0)
        .mb(8.0)
        .radius(p.k.radius.lg)
        .fill(p.k.c.bg_base)
        .border(p.hair, p.k.c.border_weak)
        .padding(p.hair)
        .clip_soft(0.0)
        .child(
            row().key("pane-header").h(56.0).px(GUTTER).gap(8.0).center_y().child(
                text(ui.pane.title())
                    .key("pane-title")
                    .role("heading")
                    .level(1)
                    .font(p.k.ty.body_medium)
                    .color(p.text()),
            ),
        )
        .children(ui.error.as_ref().map(|e| error_bar(p, e)))
        .child(body);
    let window = row()
        .key("window")
        .role("none")
        .w_full()
        .h_full()
        .fill(p.k.c.bg_deep)
        .child(sidebar(ui, p))
        .child(panel);
    rune_kit::root(window, layer)
}

fn error_bar(p: Paint, msg: &str) -> El {
    let c = &p.k.c;
    row()
        .key("error")
        .role("alert")
        .mx(GUTTER - 16.0)
        .mb(12.0)
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(p.k.radius.md)
        .fill(c.danger.bg)
        .child(icon(&icons::WARNING, 16.0).key("icon").color(c.danger.fg).a11y_hidden())
        .child(
            text(msg)
                .key("message")
                .font(p.k.ty.ui)
                .color(c.danger.fg)
                .wrap()
                .grow(1.0)
                .shrink(),
        )
        .child(
            IconButton::new(&icons::CROSS)
                .variant(IconButtonVariant::Ghost)
                .label(t("Dismiss"))
                .on_press(|s: &mut Ui| s.error = None)
                .build(p.k)
                .key("dismiss"),
        )
}

fn scrolling(content: El) -> El {
    col()
        .key("scroll")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(16.0)
        .child(col().key("content").w_full().pt(4.0).child(content))
}

// ---------------------------------------------------------------- sidebar

fn sidebar(ui: &Ui, p: Paint) -> El {
    let mut nav = col().key("nav").role("list").gap(4.0).focus_group();
    for pane in Pane::ALL {
        nav = nav.child(nav_item(p, pane, ui.pane == pane));
    }
    col()
        .key("sidebar")
        .role("navigation")
        .w(184.0)
        .h_full()
        .pt(12.0)
        .pb(12.0)
        .pl(10.0)
        .pr(6.0)
        .child(
            row()
                .key("brand")
                .h(40.0)
                .px(6.0)
                .mb(8.0)
                .gap(10.0)
                .center_y()
                .children(logo(ui))
                .child(text("Freefall").key("name").font(p.k.ty.ui_medium).color(p.text())),
        )
        .child(nav.grow(1.0))
        .child(brain_state(ui, p))
}

fn logo(ui: &Ui) -> Option<El> {
    let logo = ui.logo.as_ref().filter(|l| l.is_ready() && l.error().is_none())?;
    Some(el().key("logo").size(24.0, 24.0).pixels(logo.pixels()).a11y_hidden())
}

fn pane_icon(pane: Pane) -> &'static Icon {
    match pane {
        Pane::Chat => &icons::CHAT,
        Pane::Model => &icons::CHIP,
        Pane::Voice => &icons::MIC,
        Pane::Control => &icons::POINTER,
        Pane::Memory => &icons::MEMORY,
    }
}

fn nav_item(p: Paint, pane: Pane, on: bool) -> El {
    let c = &p.k.c;
    let item = row()
        .key(format!("nav-{pane:?}"))
        .role("listitem")
        .label(pane.title())
        .focusable(true)
        .focus_selected(on)
        .focus_ring(2.0, -2.0, c.border_focus)
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(p.k.radius.sm)
        .hover(c.hover)
        .press(c.pressed)
        .on_press_tx(move |s: &mut Ui, tx: &mut Tx| {
            tx.instant();
            s.show(pane);
        })
        .child(
            icon(pane_icon(pane), 16.0)
                .key("icon")
                .color(if on { c.icon_base } else { c.icon_muted })
                .a11y_hidden(),
        )
        .child(
            text(pane.title())
                .key("label")
                .font(p.k.ty.ui)
                .color(if on { c.text_base } else { c.text_muted })
                .grow(1.0)
                .truncate()
                .a11y_hidden(),
        );
    if on { item.fill(c.layer_02) } else { item }
}

fn brain_state(ui: &Ui, p: Paint) -> El {
    let c = &p.k.c;
    let (color, word) = match &ui.brain {
        brain::State::Ready { .. } if ui.busy() => (c.icon_accent, t("Working")),
        brain::State::Ready { .. } => (c.success.fg, t("Ready")),
        brain::State::Starting { .. } => (c.warning.fg, t("Starting")),
        brain::State::Off => (c.icon_faint, t("Off")),
        brain::State::Failed(_) => (c.danger.fg, t("Not running")),
    };
    let model = match (ui.cfg.provider().name, ui.cfg.model()) {
        ("Demo", _) => "Demo".to_string(),
        (name, model) if ui.cfg.plan() => format!("{name} {model}"),
        (_, model) => model,
    };
    col()
        .key("footer")
        .px(8.0)
        .gap(2.0)
        .child(
            row()
                .key("state")
                .gap(8.0)
                .center_y()
                .child(el().key("dot").size(8.0, 8.0).radius(4.0).fill(color).a11y_hidden())
                .child(text(word).key("word").font(p.k.ty.small).color(p.muted())),
        )
        .child(text(model).key("model").font(p.k.ty.small).color(p.faint()).truncate())
}

// ---------------------------------------------------------------- tasks

/// What Freefall may do: the mode, and whether it asks nothing in it.
const MODES: [(Mode, bool); 5] = [
    (Mode::Guide, false),
    (Mode::DryRun, false),
    (Mode::Background, false),
    (Mode::Drive, false),
    (Mode::Drive, true),
];

fn mode_text(m: (Mode, bool)) -> (&'static str, &'static str) {
    match m.0 {
        Mode::Guide => (t("Ask"), t("Answers questions about your screen and never acts.")),
        Mode::DryRun => (t("Preview"), t("Shows what it would do and clicks nothing.")),
        Mode::Background => (t("One app"), t("Works in one app while you keep using your mouse.")),
        Mode::Drive if m.1 => (
            t("Full access"),
            t(
                "Uses your mouse and keyboard and never asks, not even before it sends, deletes or buys. Esc twice stops it.",
            ),
        ),
        Mode::Drive => (
            t("Whole desktop"),
            t("Uses your mouse and keyboard. Esc twice or touching the mouse stops it."),
        ),
    }
}

fn chat(ui: &Ui, p: Paint, layer: &mut Vec<El>) -> El {
    let mut top = col().key("modes").px(GUTTER).pb(12.0).gap(8.0);
    let labels = MODES.map(|m| mode_text(m).0);
    let now = (ui.cfg.mode, ui.cfg.full_access && ui.cfg.mode == Mode::Drive);
    let at = MODES.iter().position(|m| *m == now);
    top = top.child(
        SegmentedControl::new(&labels, at)
            .label(t("What Freefall may do"))
            .width(None)
            .on_pick(|s: &mut Ui, i, _| s.choose_mode(MODES[i].0, MODES[i].1))
            .build(p.k)
            .key("mode"),
    );
    let blocked = ui.cfg.effective_mode() != ui.cfg.mode;
    let about = if blocked {
        t("The demo only shows a preview. Pick a model to let it act.")
    } else if now == (Mode::Drive, false) && !ui.cfg.takeover {
        t("Uses your mouse and keyboard. Esc twice stops it.")
    } else {
        mode_text(now).1
    };
    top = top.child(text(about).key("about").font(p.k.ty.small).color(p.muted()).wrap());
    if ui.cfg.mode == Mode::Background && !blocked {
        top = top.child(app_row(ui, p, layer));
    }
    let feed = if ui.items.is_empty() {
        welcome(ui, p)
    } else {
        feed(ui, p)
    };
    col()
        .key("chat")
        .grow(1.0)
        .min_h(0.0)
        .child(top)
        .child(feed)
        .children(consent(ui, p))
        .children(question(ui, p))
        .child(composer(ui, p))
}

fn app_row(ui: &Ui, p: Paint, layer: &mut Vec<El>) -> El {
    let current = ui.app.as_ref().map(|a| a.pid.to_string()).unwrap_or_default();
    let twice = |name: &str| ui.apps.iter().filter(|a| a.name == name).count() > 1;
    let choices = ui
        .apps
        .iter()
        .map(|a| {
            (
                a.pid.to_string(),
                if twice(&a.name) {
                    format!("{} ({})", a.name, a.pid)
                } else {
                    a.name.clone()
                },
            )
        })
        .collect();
    let pick = select(
        ui,
        p,
        layer,
        Choice {
            key: "app",
            label: t("Pick an app"),
            width: 260.0,
            current: &current,
            choices,
            set: Ui::choose_app,
        },
    );
    let again = Button::new(t("Search again"))
        .variant(ButtonVariant::Ghost)
        .disabled(ui.looking)
        .on_press(|s: &mut Ui| s.find_apps())
        .build(p.k)
        .key("again");
    let r = row().key("app-row").gap(8.0).center_y().child(pick).child(again);
    if ui.looking {
        r.child(Spinner::new().size(14.0).build(p.k).key("looking"))
    } else {
        r
    }
}

fn welcome(ui: &Ui, p: Paint) -> El {
    let talk = match &ui.keys.talk {
        Some(k) if ui.cfg.hold_to_talk => tf("Hold {} anywhere while you talk, or type below.", k),
        None if ui.cfg.hold_to_talk => t("Type below, or click the microphone, talk, and click it again.").to_string(),
        Some(k) => tf("Press {} anywhere and just talk, or type below.", k),
        None => t("Type below, or click the microphone and just talk.").to_string(),
    };
    let mut c = col()
        .key("welcome")
        .grow(1.0)
        .center()
        .gap(6.0)
        .px(GUTTER)
        .child(
            text(t("What should Freefall do?"))
                .key("title")
                .font(p.k.ty.body_medium)
                .color(p.text()),
        )
        .child(text(talk).key("how").font(p.k.ty.ui).color(p.muted()).wrap());
    if ui.cfg.demo() {
        c = c.child(
            text(t("This is the demo: a fixed script without a model."))
                .key("demo")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap(),
        );
        c = c.child(
            Button::new(t("Pick a model"))
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut Ui| s.pane = Pane::Model)
                .build(p.k)
                .key("pick")
                .mt(8.0),
        );
    }
    c
}

fn feed(ui: &Ui, p: Paint) -> El {
    let mut list = col().key("items").w_full().px(GUTTER).py(8.0).gap(8.0).role("log");
    for (i, item) in ui.items.iter().enumerate() {
        list = list.child(entry(p, item).key(format!("item{i}")));
    }
    if ui.busy() && !matches!(ui.items.last(), Some(Item::Step { done: false, .. })) {
        let word = if ui.connecting { t("Connecting") } else { t("Thinking") };
        list = list.child(
            row()
                .key("busy")
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(14.0).build(p.k).key("spinner"))
                .child(text(word).key("word").font(p.k.ty.ui).color(p.muted())),
        );
    }
    col()
        .key("feed")
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_edge_fade(16.0)
        .child(list)
}

fn entry(p: Paint, item: &Item) -> El {
    let c = &p.k.c;
    let line = |glyph: El, what: &str, color| {
        row()
            .gap(8.0)
            .child(el().key("glyph-box").size(16.0, 16.0).center().child(glyph))
            .child(text(what).key("what").font(p.k.ty.ui).color(color).wrap().shrink())
    };
    match item {
        Item::You(what) => row().pt(8.0).child(el().key("gap").grow(1.0).min_w(48.0)).child(
            col()
                .key("bubble")
                .shrink()
                .px(12.0)
                .py(8.0)
                .radius(p.k.radius.lg)
                .fill(c.layer_02)
                .child(
                    text(what)
                        .key("what")
                        .font(p.k.ty.ui)
                        .color(p.text())
                        .wrap()
                        .selectable(true),
                ),
        ),
        Item::Said(what) => row().pr(48.0).child(
            text(what)
                .key("what")
                .font(p.k.ty.ui)
                .color(p.text())
                .wrap()
                .shrink()
                .selectable(true),
        ),
        Item::Step { what, done: false, .. } => {
            line(Spinner::new().size(14.0).build(p.k).key("glyph"), what, p.muted())
        }
        Item::Step { what, error: None, .. } => line(
            icon(&icons::CHECK, 14.0).key("glyph").color(c.success.fg).a11y_hidden(),
            what,
            p.muted(),
        ),
        Item::Step {
            what, error: Some(e), ..
        } => line(
            icon(&icons::CROSS, 14.0).key("glyph").color(c.warning.fg).a11y_hidden(),
            &format!("{what}: {e}"),
            p.muted(),
        ),
        Item::Note(what) => row().child(text(what).key("what").font(p.k.ty.small).color(p.faint()).wrap()),
        Item::Problem(what) => line(
            icon(&icons::WARNING, 14.0)
                .key("glyph")
                .color(c.danger.fg)
                .a11y_hidden(),
            what,
            c.danger.fg,
        ),
    }
}

/// A card that needs a click before anything goes on.
fn ask_card(p: Paint, key: &str, title: &str, detail: &str, buttons: Vec<El>) -> El {
    let c = &p.k.c;
    row()
        .key(key)
        .role("alert")
        .mx(GUTTER)
        .mb(8.0)
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .radius(p.k.radius.lg)
        .fill(c.layer_01)
        .border(p.hair, c.border_strong)
        .child(
            col()
                .key("copy")
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(text(title).key("title").font(p.k.ty.ui_medium).color(p.text()).wrap())
                .child(text(detail).key("detail").font(p.k.ty.ui).color(p.muted()).wrap()),
        )
        .children(buttons)
}

fn consent(ui: &Ui, p: Paint) -> Option<El> {
    if !ui.consent {
        return None;
    }
    let no = Button::new(t("No"))
        .on_press(|s: &mut Ui| s.choose_mode(Mode::DryRun, false))
        .build(p.k)
        .key("no");
    let yes = Button::new(t("Allow"))
        .variant(ButtonVariant::Contrast)
        .on_press(|s: &mut Ui| s.allow_drive(true))
        .build(p.k)
        .key("yes");
    Some(ask_card(
        p,
        "consent",
        t("Let Freefall use your mouse and keyboard?"),
        if ui.cfg.full_access {
            t("It can then click and type in every app, without asking you again. Your desktop asks once more.")
        } else {
            t("It can then click and type in every app. Before risky steps it asks. Your desktop asks once more.")
        },
        vec![no, yes],
    ))
}

fn question(ui: &Ui, p: Paint) -> Option<El> {
    let q = ui.question.as_ref()?;
    let no = Button::new(t("No"))
        .on_press(|s: &mut Ui| s.answer(false))
        .build(p.k)
        .key("no");
    let yes = Button::new(t("Allow"))
        .variant(ButtonVariant::Contrast)
        .on_press(|s: &mut Ui| s.answer(true))
        .build(p.k)
        .key("yes");
    Some(ask_card(
        p,
        "question",
        t("May Freefall do this?"),
        &q.summary,
        vec![no, yes],
    ))
}

fn composer(ui: &Ui, p: Paint) -> El {
    let talking = ui.talking;
    let field = col().key("field").grow(1.0).child(
        TextInput::new(&ui.ask)
            .placeholder(if talking && ui.cfg.hold_to_talk {
                t("Say it, then let go or click the microphone")
            } else if talking {
                t("Freefall listens. Just talk, or type")
            } else {
                t("Type a task")
            })
            .label(t("Type a task"))
            .width(None)
            .height(36.0)
            .on_edit(|s: &mut Ui| &mut s.ask)
            .on_submit(|s: &mut Ui, _| s.submit())
            .build(p.k)
            .key("ask"),
    );
    let mic = IconButton::new(if talking { &icons::MIC_OFF } else { &icons::MIC })
        .label(match (talking, ui.cfg.hold_to_talk) {
            (true, true) => t("Send what you said"),
            (true, false) => t("Stop listening"),
            (false, _) => t("Talk"),
        })
        .control_size(rune_kit::ControlSize::Large)
        .on_press(|s: &mut Ui| s.toggle_talk())
        .build(p.k)
        .key("mic");
    let go = if ui.busy() {
        IconButton::new(&icons::STOP)
            .variant(IconButtonVariant::Contrast)
            .label(t("Stop"))
            .on_press(|s: &mut Ui| s.stop())
    } else {
        IconButton::new(&icons::SEND)
            .variant(IconButtonVariant::Contrast)
            .label(t("Send"))
            .on_press(|s: &mut Ui| s.submit())
    };
    row()
        .key("composer")
        .px(GUTTER)
        .pt(4.0)
        .pb(16.0)
        .gap(8.0)
        .center_y()
        .child(field)
        .children(talking.then(|| ui.level.view(p)))
        .child(mic)
        .child(go.control_size(rune_kit::ControlSize::Large).build(p.k).key("go"))
}

// ---------------------------------------------------------------- settings

fn model(ui: &Ui, p: Paint, layer: &mut Vec<El>) -> El {
    let provider = ui.cfg.provider();
    let choices = crate::config::PROVIDERS
        .iter()
        .map(|x| (x.name.to_string(), x.name.to_string()))
        .collect();
    let who = select(
        ui,
        p,
        layer,
        Choice {
            key: "provider",
            label: t("Provider"),
            width: 220.0,
            current: provider.name,
            choices,
            set: Ui::choose_provider,
        },
    );
    let mut rows = vec![setting_row(p, "provider", t("Provider"), Some(t(provider.hint)), who)];
    if ui.cfg.plan() {
        rows.push(sign_in_row(ui, p, provider.vendor));
    }
    if !ui.cfg.demo() {
        let about = match provider.vendor {
            "claude-code" => t("“haiku” is the fastest, “sonnet” and “opus” think harder."),
            "chatgpt" => t("Leave it empty for the one Codex uses."),
            _ => t("It must be able to read images."),
        };
        let field = TextInput::new(&ui.model)
            .label(t("Model"))
            .width(Some(220.0))
            .spellcheck(false)
            .on_edit(|s: &mut Ui| &mut s.model)
            .on_submit(|s: &mut Ui, _| s.save_model())
            .on_blur(|s: &mut Ui, _| s.save_model())
            .build(p.k)
            .key("model-field");
        rows.push(setting_row(p, "model", t("Model"), Some(about), field));
    }
    if provider.key.is_some() {
        rows.push(key_row(ui, p, provider.name));
    }
    page("model").child(section(p, "who", t("Who thinks"), rows)).child(section(
        p,
        "sends",
        t("What leaves this computer"),
        vec![note(
            p,
            if ui.cfg.demo() || provider.vendor == "ollama" {
                t("Nothing: the model runs here.")
            } else {
                t("While a task runs, pictures of what you share and your request go to the provider. Nothing is sent in between.")
            },
        )],
    ))
}

fn sign_in_row(ui: &Ui, p: Paint, vendor: &str) -> El {
    let claude = vendor == "claude-code";
    let state = ui
        .plans
        .as_ref()
        .map(|s| s.get(vendor).map(String::as_str).unwrap_or("missing"));
    let about = match state {
        None => t("Looking for it"),
        Some("ready") => t("Found on this computer. Freefall never sees your password or token."),
        Some("signed-out") if claude => t("Run “claude auth login” in a terminal, then check again."),
        Some("signed-out") => t("Run “codex login” in a terminal, then check again."),
        Some(_) if claude => t("Claude Code is not installed: claude.com/claude-code"),
        Some(_) => t("The Codex CLI is not installed: developers.openai.com/codex"),
    };
    let control = match state {
        None => Spinner::new().size(14.0).build(p.k).key("looking"),
        Some("ready") => row()
            .key("there")
            .gap(8.0)
            .center_y()
            .child(
                icon(&icons::CHECK, 14.0)
                    .key("icon")
                    .color(p.k.c.success.fg)
                    .a11y_hidden(),
            )
            .child(text(t("Signed in")).key("word").font(p.k.ty.ui).color(p.text())),
        Some(_) => Button::new(t("Check again"))
            .on_press(|s: &mut Ui| s.check_plans())
            .build(p.k)
            .key("check"),
    };
    setting_row(p, "sign-in", t("Sign-in"), Some(about), control)
}

fn key_row(ui: &Ui, p: Paint, provider: &str) -> El {
    let there = ui.stored.contains(provider);
    let field = TextInput::new(&ui.key)
        .label(t("API key"))
        .placeholder(if there { t("Saved") } else { t("Paste it here") })
        .width(Some(220.0))
        .secure()
        .on_edit(|s: &mut Ui| &mut s.key)
        .on_submit(|s: &mut Ui, _| s.save_key())
        .build(p.k)
        .key("key-field");
    let button = if there && ui.key.text.is_empty() {
        Button::new(t("Delete"))
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut Ui| s.delete_key())
    } else {
        Button::new(t("Save"))
            .variant(ButtonVariant::Contrast)
            .on_press(|s: &mut Ui| s.save_key())
    };
    let control = row()
        .key("key-control")
        .gap(8.0)
        .center_y()
        .child(field)
        .child(button.build(p.k).key("key-button"));
    setting_row(
        p,
        "key",
        t("API key"),
        Some(t("It stays in your desktop's password store.")),
        control,
    )
}

fn note(p: Paint, what: &str) -> El {
    row().key("note").px(ROW_PX).py(12.0).child(
        text(what)
            .key("text")
            .font(p.k.ty.ui)
            .color(p.muted())
            .wrap()
            .grow(1.0)
            .shrink(),
    )
}

const LANGUAGES: [(&str, &str); 12] = [
    ("de", "Deutsch"),
    ("en", "English"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("pt", "Português"),
    ("ru", "Русский"),
    ("sv", "Svenska"),
    ("tr", "Türkçe"),
    ("uk", "Українська"),
];

fn voice(ui: &Ui, p: Paint, layer: &mut Vec<El>) -> El {
    let size = |mb: u32| {
        if mb >= 1000 {
            format!("{:.1} GB", mb as f32 / 1000.0)
        } else {
            format!("{mb} MB")
        }
    };
    let mut choices: Vec<(String, String)> = crate::config::SPEECH
        .iter()
        .map(|(id, name, mb)| (id.to_string(), format!("{name} · {}", size(*mb))))
        .collect();
    choices.push((crate::config::SPEECH_CLOUD.into(), "OpenAI".into()));
    let pick = select(
        ui,
        p,
        layer,
        Choice {
            key: "speech",
            label: t("Speech model"),
            width: 220.0,
            current: &ui.cfg.speech,
            choices,
            set: Ui::choose_speech,
        },
    );
    let cloud = ui.cfg.speech == crate::config::SPEECH_CLOUD;
    let about = if cloud {
        t("Your voice goes to OpenAI and needs a key there.")
    } else {
        t("Runs on this computer. Your voice never leaves it.")
    };
    let mut rows = vec![setting_row(p, "speech", t("Speech model"), Some(about), pick)];
    if !cloud {
        let control = match &ui.download {
            Some((_, at)) => row()
                .key("loading")
                .gap(8.0)
                .center_y()
                .child(Spinner::new().size(14.0).build(p.k).key("spinner"))
                .child(
                    text(format!("{:.0} %", at * 100.0))
                        .key("at")
                        .font(p.k.ty.ui)
                        .color(p.muted()),
                ),
            None if ui.speech_usable() => text(t("On this computer"))
                .key("there")
                .font(p.k.ty.ui)
                .color(p.muted()),
            None => Button::new(t("Download"))
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut Ui| s.install_speech())
                .build(p.k)
                .key("download"),
        };
        rows.push(setting_row(p, "file", t("Download"), None, control));
    }
    let mut languages = vec![(String::new(), t("Detect").to_string())];
    languages.extend(LANGUAGES.iter().map(|(c, n)| (c.to_string(), n.to_string())));
    let language = select(
        ui,
        p,
        layer,
        Choice {
            key: "language",
            label: t("Language"),
            width: 220.0,
            current: &ui.cfg.language,
            choices: languages,
            set: Ui::choose_language,
        },
    );
    rows.push(setting_row(
        p,
        "language",
        t("Language"),
        Some(t("What you speak. Freefall answers in it too.")),
        language,
    ));
    let hold = ui.cfg.hold_to_talk;
    let how = SegmentedControl::new(&[t("All the time"), t("Push to talk")], Some(hold as usize))
        .label(t("When Freefall listens"))
        .on_pick(|s: &mut Ui, i, _| s.choose_talk(i == 1))
        .build(p.k)
        .key("how");
    page("voice")
        .child(section(p, "mic", t("Microphone"), microphone(ui, p)))
        .child(section(p, "model", t("Speech to text"), rows))
        .child(section(
            p,
            "talk",
            t("Talking"),
            vec![
                setting_row(p, "how", t("When Freefall listens"), None, how),
                shortcut(
                    p,
                    "talk-keys",
                    t("Talk"),
                    if hold {
                        t("Hold the keys while you talk. When you let go, it goes out.")
                    } else {
                        t("Press once and Freefall listens all the time, also while it works. Press again to end it.")
                    },
                    &ui.keys.talk,
                ),
                shortcuts_note(p),
            ],
        ))
}

fn microphone(ui: &Ui, p: Paint) -> Vec<El> {
    let times = format!("{:.0}×", ui.cfg.mic_gain());
    let louder = row()
        .key("louder")
        .gap(12.0)
        .center_y()
        .child(
            Slider::new("boost", ui.cfg.mic_boost)
                .range(0.0..=MAX_BOOST)
                .step(2.0)
                .label(t("Microphone volume"))
                .hide_label()
                .value_text(times.clone())
                .width(180.0)
                .on_change(|s: &mut Ui, db, done| s.boost_mic(db, done))
                .build(p.k),
        )
        .child(text(times).key("times").w(32.0).font(p.k.ty.ui).color(p.muted()));
    let on = ui.talking || ui.testing;
    let mut check = row().key("check").gap(12.0).center_y();
    if on {
        check = check.child(ui.level.view(p));
    }
    if !ui.talking {
        check = check.child(
            Button::new(if ui.testing { t("Done") } else { t("Test") })
                .on_press(|s: &mut Ui| s.test_mic(!s.testing))
                .build(p.k)
                .key("test"),
        );
    }
    let hint = if on {
        t("Speak normally: the dots should grow clearly, and stay small when you are quiet.")
    } else {
        t("Shows how loud you are. Nothing is recorded or sent.")
    };
    vec![
        setting_row(
            p,
            "boost",
            t("Microphone volume"),
            Some(t("Makes the microphone louder, only for Freefall.")),
            louder,
        ),
        setting_row(p, "check", t("Test the microphone"), Some(hint), check),
    ]
}

fn shortcut(p: Paint, key: &str, title: &str, about: &str, keys: &Option<String>) -> El {
    let shown = keys.clone().unwrap_or_else(|| t("Not set").into());
    let chip = text(shown)
        .key("keys")
        .font(p.k.ty.ui)
        .color(if keys.is_some() { p.text() } else { p.faint() })
        .px(8.0)
        .py(3.0)
        .radius(p.k.radius.sm)
        .fill(p.k.c.layer_02);
    setting_row(p, key, title, Some(about), chip)
}

fn shortcuts_note(p: Paint) -> El {
    note(
        p,
        t("Change the keys in your desktop's shortcut settings, under Freefall."),
    )
    .key("where")
}

fn control(ui: &Ui, p: Paint) -> El {
    let title = t("Take over any time");
    let takeover = if ui.takeover {
        let about = if ui.cfg.takeover {
            t("Press Esc twice, move the mouse or type: Freefall lets go at once.")
        } else {
            t("Your mouse and keyboard do not interrupt it. Esc twice and the stop keys still stop it.")
        };
        toggle_row(p, "takeover", title, about, ui.cfg.takeover, Ui::toggle_takeover)
    } else {
        let about = t("Off: your user is not in the “input” group. The stop keys still work.");
        let state = text(t("Off")).key("state").font(p.k.ty.ui).color(p.muted());
        setting_row(p, "takeover", title, Some(about), state)
    };
    page("control")
        .child(section(
            p,
            "allow",
            t("Whole desktop"),
            vec![
                toggle_row(
                    p,
                    "drive",
                    t("Use mouse and keyboard"),
                    t("Only in the mode “Whole desktop”. Switching it off also takes the permission back from your desktop."),
                    ui.cfg.drive_consent,
                    Ui::toggle_consent,
                ),
                note(p, t("Before it clicks something risky, like Send or Delete, Freefall asks you first. Only in “Full access” it never does. Pressing Enter is always allowed.")),
            ],
        ))
        .child(section(
            p,
            "stop",
            t("Stopping"),
            vec![
                takeover,
                shortcut(p, "stop-keys", t("Stop keys"), t("Work from every app."), &ui.keys.stop),
                shortcuts_note(p),
            ],
        ))
}

fn memory(ui: &Ui, p: Paint) -> El {
    let known = ui.memory.clone().unwrap_or_default();
    let mut rows: Vec<El> = known
        .facts
        .iter()
        .rev()
        .enumerate()
        .map(|(i, fact)| {
            let gone = fact.clone();
            let forget = IconButton::new(&icons::CROSS)
                .variant(IconButtonVariant::Ghost)
                .label(tf("Forget: {}", fact))
                .on_press(move |s: &mut Ui| s.forget(gone.clone()))
                .build(p.k)
                .key("forget");
            setting_row(p, &format!("fact{i}"), fact, None, forget)
        })
        .collect();
    if rows.is_empty() {
        rows.push(note(
            p,
            t("Nothing yet. Say for example: “Remember that I use Firefox.” It also picks things up by itself."),
        ));
    }
    let mut page = page("memory").child(section(
        p,
        "learning",
        t("Learning"),
        vec![
            toggle_row(
                p,
                "learn",
                t("Learn along"),
                t("Freefall keeps what you like, what you correct and what works on this computer, for later tasks."),
                ui.cfg.learn,
                Ui::toggle_learning,
            ),
            note(
                p,
                t("Kept in a file on this computer. The model you picked gets it with every task. Passwords are left out."),
            ),
        ],
    ));
    page = page.child(section(p, "facts", t("What it knows"), rows));
    if !known.facts.is_empty() || !known.tasks.is_empty() {
        let all = Button::new(t("Forget everything"))
            .on_press(|s: &mut Ui| s.forget_all())
            .build(p.k)
            .key("all");
        page = page.child(section(
            p,
            "clear",
            t("Clear"),
            vec![setting_row(
                p,
                "everything",
                t("Forget everything"),
                Some(t("Also the last requests, which it keeps to know what came before.")),
                all,
            )],
        ));
    }
    page
}
