//! Line icons on a 24 point grid (Lucide, ISC licence), in the text colour.

use rune::Icon;

macro_rules! line_icon {
    ($static:ident, $name:literal, [$($d:literal),+ $(,)?]) => {
        pub static $static: Icon = Icon {
            name: $name,
            view: 24.0,
            body: concat!($(
                "<path d=\"", $d,
                "\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.75\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
            ),+),
        };
    };
}

line_icon!(CHAT, "ff-chat", ["M7.9 20A9 9 0 1 0 4 16.1L2 22Z"]);
line_icon!(
    CHIP,
    "ff-chip",
    [
        "M6 4h12a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z",
        "M9 9h6v6H9z",
        "M15 2v2",
        "M15 20v2",
        "M2 15h2",
        "M2 9h2",
        "M20 15h2",
        "M20 9h2",
        "M9 2v2",
        "M9 20v2",
    ]
);
line_icon!(
    MIC,
    "ff-mic",
    [
        "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z",
        "M19 10v2a7 7 0 0 1-14 0v-2",
        "M12 19v3"
    ]
);
line_icon!(
    MIC_OFF,
    "ff-mic-off",
    [
        "M2 2l20 20",
        "M18.89 13.23A7.12 7.12 0 0 0 19 12v-2",
        "M5 10v2a7 7 0 0 0 12 5",
        "M15 9.34V5a3 3 0 0 0-5.68-1.33",
        "M9 9v3a3 3 0 0 0 5.12 2.12",
        "M12 19v3"
    ]
);
line_icon!(
    POINTER,
    "ff-pointer",
    [
        "M4.037 4.688a.495.495 0 0 1 .651-.651l16 6.5a.5.5 0 0 1-.063.947l-6.124 1.58a2 2 0 0 0-1.438 1.435l-1.579 6.126a.5.5 0 0 1-.947.063z"
    ]
);
line_icon!(
    MEMORY,
    "ff-memory",
    ["M19 21l-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"]
);
line_icon!(SEND, "ff-send", ["M5 12l7-7l7 7", "M12 19V5"]);
line_icon!(CHECK, "ff-check", ["M20 6L9 17l-5-5"]);
line_icon!(CROSS, "ff-cross", ["M18 6L6 18", "M6 6l12 12"]);
line_icon!(
    WARNING,
    "ff-warning",
    [
        "M21.73 18l-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3z",
        "M12 9v4",
        "M12 17h.01"
    ]
);

pub static STOP: Icon = Icon {
    name: "ff-stop",
    view: 24.0,
    body: "<rect x=\"6\" y=\"6\" width=\"12\" height=\"12\" rx=\"2.5\" fill=\"currentColor\"/>",
};
