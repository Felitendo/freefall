//! The small bar at the top of the screen: what Freefall hears and does,
//! with a stop button, and the question it needs an answer to. It never takes
//! the keyboard, and clicks beside it go to the app below.

use rune::{AppHandle, Cx, El, Live, OverlayInput, OverlayOptions, OverlaySpec, ScreenEdge, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Spinner};

use crate::controls::{DESCRIPTION, Paint};
use crate::i18n::t;
use crate::icons;
use crate::ui::Ui;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Look {
    #[default]
    Listening,
    Busy {
        title: String,
        detail: Option<String>,
    },
    Ask {
        summary: String,
        seconds: u64,
    },
    Done {
        text: String,
        good: bool,
        /// The closing line under an explanation.
        under: Option<String>,
    },
}

pub struct Hud {
    pub look: Look,
    pub level: Meter,
    /// The microphone is open, whatever else the bar shows.
    pub talking: bool,
    /// Push to talk: it goes out when the keys go up.
    pub hold: bool,
    pub app: Option<AppHandle<Ui>>,
}

pub const SIZE: (f32, f32) = (480.0, 380.0);

pub fn spec() -> rune::ConfiguredOverlay<Hud> {
    OverlaySpec {
        name: "freefall-status",
        size: SIZE,
        edge: ScreenEdge::Top,
        margin: 12.0,
        align: rune::Align::Center,
        inset: 0.0,
        interactive: true,
        view,
    }
    .options(OverlayOptions {
        input: OverlayInput::Regions,
        ..OverlayOptions::default()
    })
}

/// How loud the user is, as five dots that grow with the voice.
#[derive(Clone)]
pub struct Meter([Live<f32>; 5]);

const SHARES: [f32; 5] = [0.5, 0.8, 1.0, 0.75, 0.55];

impl Default for Meter {
    fn default() -> Self {
        let m = Meter(std::array::from_fn(|_| Live::new(0.0)));
        m.set(0.0);
        m
    }
}

impl Meter {
    pub fn set(&self, level: f32) {
        for (dot, share) in self.0.iter().zip(SHARES) {
            dot.set(0.3 + 0.7 * (level * 1.3 * share).min(1.0));
        }
    }

    pub fn view(&self, p: Paint) -> El {
        let dots = self.0.iter().enumerate().map(|(i, dot)| {
            el().key(format!("dot{i}"))
                .size(9.0, 9.0)
                .radius(4.5)
                .fill(p.k.c.danger.fg)
                .live_scale(dot)
        });
        row().key("meter").gap(2.0).center_y().a11y_hidden().children(dots)
    }
}

fn press(h: &mut Hud, f: fn(&mut Ui)) {
    if let Some(app) = &h.app {
        app.update(move |s, _| f(s));
    }
}

pub fn view(h: &Hud, cx: &mut Cx<Hud>) -> El {
    let p = Paint::new(true, cx.env().scale);
    let c = &p.k.c;
    // A sentence to read is no headline.
    let long = |s: &str| s.chars().count() > 60 || s.contains('\n');
    let copy = |title: &str, detail: Option<&str>| {
        col()
            .key("copy")
            .shrink()
            .gap(1.0)
            .child(
                text(title)
                    .key("title")
                    .font(if long(title) { p.k.ty.ui } else { p.k.ty.ui_medium })
                    .color(p.text())
                    .wrap()
                    .max_lines(14),
            )
            .children(detail.map(|d| {
                text(d)
                    .key("detail")
                    .font(DESCRIPTION)
                    .color(p.muted())
                    .wrap()
                    .max_lines(2)
            }))
    };
    let stop = || {
        IconButton::new(&icons::STOP)
            .variant(IconButtonVariant::Ghost)
            .label(t("Stop"))
            .on_press(|h: &mut Hud| press(h, Ui::stop))
            .build(p.k)
            .key("stop")
    };
    let inside = match &h.look {
        Look::Listening => row()
            .child(h.level.view(p))
            .child(copy(
                t("Listening"),
                Some(if h.hold {
                    t("Say it, then let go")
                } else {
                    t("Say what Freefall should do")
                }),
            ))
            .child(stop()),
        Look::Busy { title, detail } => row()
            .child(Spinner::new().size(16.0).build(p.k).key("spinner"))
            .child(copy(title, detail.as_deref()))
            .children(h.talking.then(|| h.level.view(p)))
            .child(stop()),
        Look::Done { text, good, under } => {
            let (glyph, tint) = if *good {
                (&icons::CHECK, c.success.fg)
            } else {
                (&icons::WARNING, c.warning.fg)
            };
            let sign = icon(glyph, 16.0).key("glyph").color(tint).a11y_hidden();
            let copy = copy(text, under.as_deref());
            let meter = h.talking.then(|| h.level.view(p));
            let open = Button::new(t("Open"))
                .variant(ButtonVariant::Ghost)
                .on_press(|h: &mut Hud| {
                    if let Some(app) = &h.app {
                        app.open();
                    }
                })
                .build(p.k)
                .key("open");
            let dismiss = IconButton::new(&icons::CROSS)
                .variant(IconButtonVariant::Ghost)
                .label(t("Dismiss"))
                .on_press(|h: &mut Hud| press(h, Ui::dismiss))
                .build(p.k)
                .key("dismiss");
            if long(text) {
                // The whole width for the text, the rest under it.
                let space = el().key("space").grow(1.0);
                let foot = row().key("foot").gap(12.0).center_y().child(sign).children(meter);
                col().child(copy).child(foot.child(space).child(open).child(dismiss))
            } else {
                row().child(sign).child(copy).children(meter).child(open).child(dismiss)
            }
        }
        Look::Ask { summary, seconds } => col()
            .child(copy(t("May Freefall do this?"), Some(summary)))
            .child(
                row()
                    .key("answers")
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(format!("{seconds} s"))
                            .key("left")
                            .font(p.k.ty.small)
                            .color(p.faint())
                            .grow(1.0),
                    )
                    .child(
                        Button::new(t("No"))
                            .on_press(|h: &mut Hud| press(h, |s| s.answer(false)))
                            .build(p.k)
                            .key("no"),
                    )
                    .child(
                        Button::new(t("Allow"))
                            .variant(ButtonVariant::Contrast)
                            .on_press(|h: &mut Hud| press(h, |s| s.answer(true)))
                            .build(p.k)
                            .key("yes"),
                    ),
            )
            .min_w(300.0),
    };
    let pill = inside
        .key("pill")
        .hit()
        .role("status")
        .label("Freefall")
        .max_w(SIZE.0 - 24.0)
        .min_h(44.0)
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .radius(16.0)
        .fill(c.bg_base)
        .border(p.hair, c.border_strong);
    let stacked = match &h.look {
        Look::Ask { .. } => true,
        Look::Done { text, .. } => long(text),
        _ => false,
    };
    let pill = if stacked { pill } else { pill.center_y() };
    row()
        .key("hud")
        .w_full()
        .h_full()
        .justify_center()
        .child(col().key("top").child(pill))
}
