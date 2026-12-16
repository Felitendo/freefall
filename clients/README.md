# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows`, `linux`. The macOS
client is the Swift package in `app/` (moving to `clients/macos/`). Layout,
technology choice and first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crate only
make check-windows      # type-check the real Windows backends from any OS (needs the msvc target in rustup)
make test-linux         # Linux crate only
make check-linux        # type-check the Linux backends for x86_64 Linux from any OS (rustup target)
make e2e-linux          # Linux only: real backends against Xvfb, at-spi2-core and GTK windows
make appimage-linux     # Linux x86_64 only: AppImage with the bundled brain (never published)
make build-clients      # release binaries
```

The Windows client's real backends, its fixture app, end-to-end test and MSI
packaging: `windows/README.md`.

Every test runs on any OS: the OS seams (`core/src/backend.rs`: capture,
accessibility, input, process identity) have fakes (`core/src/fakes.rs`) that
never capture the real screen or touch the real pointer or keyboard. The
end-to-end tests start the brain with the scripted fake model
(`scripts/fake_brain.py`, loopback only, no key) when `FREEFALL_PYTHON` points
at a Python with the brain installed; `make test-clients` sets it.

Try a client against a local brain, with the fakes:

```
cargo run --manifest-path clients/Cargo.toml -p freefall-linux -- --fake --text "show me a dry run"
```

Modes: dry-run (the default), background, guide (explain, point and draw;
the client refuses every acting command itself) and drive (needs the app's
consent flow, so the headless binaries refuse it).

## Linux window

`linux-gui` is the desktop app around the Linux client: a window, a tray icon,
a status bar and global keys to talk and to stop. It is its own workspace,
because its UI toolkit (Rune) is a pinned git dependency the client does not
need.

```
cargo run --manifest-path clients/linux-gui/Cargo.toml            # needs .venv with Freefall
cargo run --manifest-path clients/linux-gui/Cargo.toml -- --scene model --snap model.png
```

It starts the brain itself, keeps API keys in the desktop's password store and
picks a signed-in Claude Code or Codex CLI when there is one. "Whole desktop"
uses the RemoteDesktop portal after the user allowed it twice: in the window
and in the desktop's own dialog. While a task runs, touching the mouse or the
keyboard takes over; that needs read access to `/dev/input` (the `input`
group). Without it the stop keys remain. The user can switch that off; Esc
twice and the stop keys stay.

Talking is hands-free: the talk keys (Ctrl+Alt+Space) switch the conversation
on and off. While it is on, the microphone stays open and the status bar says
so. Each sentence goes to the brain when the speaker pauses for 0.9 s; what is
said while a task runs takes its place, and "stop" ends it. Only loudness is
looked at before that, so a video playing on the speakers is heard too. The
stop keys end the running task first, and with nothing running the
conversation. With push to talk instead (a setting), the microphone is open
while the keys are down and everything said is one request; in "Whole desktop"
pressing them ends the running task, because held keys would turn its typing
into shortcuts. The window starts its brain with `--conversation`, and with
`--allow-enter`: Return never asks, clicks on Send or Delete still do.

"Full access" is "Whole desktop" without any question, also before sending,
deleting or buying (`confirmations: false` in `session.create`). What the
brain refuses outright, such as destructive shell commands, stays refused.

The microphone can be made up to 36 dB louder for Freefall alone, with a test
that shows the level; the system's own volume is not touched.

It learns (`serve --memory`, a switch in the window): the model writes down
lasting facts about the user and this computer, and gets them and the last
requests back with every task, in `~/.freefall/memory.json`. The window lists
them; `freefall memory` does the same in a terminal (`forget TEXT`, `clear`).

Follow-ups like "no, Ben" or "and the other one" work because the model gets
the last twelve exchanges of the past half hour: what was said, what it did and
what it answered, also for a request that was cut off. They are kept by the
brain, not the session, so a pause does not end the conversation, and they are
never written to disk.

Apps are started with `open "Name"` rather than through the app menu, and the
next screenshot waits until the window is there and has come to rest (6 s at
most). In the app menu, typing waits for it to open and Return for its search.

Checked on KDE Plasma 6 (Wayland, 125 % scaling): pointer, scroll, drag and
typing land where they should, takeover, stop keys, hands-free talk with a
local speech model. Not checked on GNOME.

## Linux client

```
freefall-linux [--brain URL] [--text TEXT] [--mode dry-run|background|guide] [--private NAME|pid:N]
```

| Part | X11 | Wayland |
|---|---|---|
| Full screen (default) | root window, RandR monitors | ScreenCast portal, monitor source, PipeWire (`pipewire` feature) |
| Private mode (fail closed) | the target's own window pixmaps (Composite) on a black frame; windows by `_NET_WM_PID` plus /proc start time; a window shows only after Damage reports the app redrew all of it since its pixmap was made (first redirect, map, resize) | ScreenCast portal, window source (the compositor streams that one window) |
| Accessibility (Private mode only) | AT-SPI over zbus, only connections whose pid (and start time) is the target, checked again for every bus name met while walking; password text never read; full-screen runs never touch AT-SPI | same |
| Background mode | AT-SPI Action (a press-like action only, never "action 0"), EditableText, Component.GrabFocus; pointer and keyboard untouched; coordinate input refused | same |
| Drive mode | XTest (refused while the user holds a modifier) | RemoteDesktop portal |
| Esc twice | XInput2 raw events; XTest input is tagged as the agent's | GlobalShortcuts portal stop shortcut (default Super+Esc), stops everything at once; counts only when the compositor reports the keys it bound |

Background mode needs a working stop monitor: without one (no XInput2, or a
stop shortcut the compositor did not bind) only dry-run and guide run.
Portal calls time out (10 s for a call, 120 s for a dialog answer).

`--private NAME` matches /proc comm, the executable name, X11 WM_CLASS or the
AT-SPI application name; two running instances are refused (use `pid:N`).
The client sends `platform: "linux"` in session.create (the core derives it
from the client name).

What has run where:

- macOS: every pure part (pixels and JPEG, window ownership, paint tracking,
  the AT-SPI walk over a scripted bus, key maps, XInput2 mapping, portal
  parsing, target resolution, the stop-monitor rule) is unit-tested;
  `make check-linux` type-checks and clippy-checks all Linux code except the
  `pipewire` module.
- Real Linux (Ubuntu 24.04, Xvfb, throwaway machine): `scripts/e2e.sh`
  passes, and `pw.rs` type-checks against libpipewire. The Wayland portals
  at runtime have not run; the AppImage script has run there (see the PR).
- Wayland Private mode: the portal does not say which process owns the
  window the user picked, so the binding is the user's pick in the dialog.

The AppImage script remaps build paths in the binary (`--remap-path-prefix`),
drops pip's `direct_url.json`, and fails if the home or repo path appears in
the client, the brain or its metadata.

Dependencies are pinned exactly in `Cargo.toml` and fixed with checksums in
`Cargo.lock`; build with `--locked`. Add one only pinned, with a reason.
Linux: `x11rb` 0.13.2, `zbus` 5.19.0 (pure Rust), `jpeg-encoder` 0.6.1 (pure
Rust, all OSes), `pipewire` 0.9.2 (optional, needs libpipewire-0.3 and clang).
