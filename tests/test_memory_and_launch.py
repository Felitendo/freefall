"""Long-term memory (`serve --memory`) and patience while an app starts."""

import asyncio
import json
import stat
import time

import pytest

import test_server
from test_server import client, frame, send

from freefall.brain import loop
from freefall.brain.prompt import system_prompt
from freefall.cli import main
from freefall.config import CWD_CONFIG_UNTRUSTED, Config
from freefall.memory import MAX_FACTS, MAX_TASKS, Memory, clean
from freefall.providers.fake import FakeProvider


# ---------------------------------------------------------------- the file
def test_facts_are_kept_once_and_the_oldest_goes_first(tmp_path):
    m = Memory.in_data_dir(tmp_path / "new")
    assert m.facts() == [] and "(empty so far)" in m.hint()
    m.remember("Uses Firefox")
    m.remember("  uses   firefox. ")
    assert m.facts() == ["uses firefox."]
    assert m.forget("Uses Firefox") and not m.forget("Uses Firefox")
    for i in range(MAX_FACTS + 3):
        m.remember(f"fact {i}")
    assert len(m.facts()) == MAX_FACTS and m.facts()[0] == "fact 3"
    for i in range(MAX_TASKS + 2):
        m.add_task(f"task {i}", "ok")
    assert len(m.tasks()) == MAX_TASKS
    assert stat.S_IMODE(m.path.stat().st_mode) == 0o600
    m.clear()
    assert m.facts() == [] and m.tasks() == []


@pytest.mark.parametrize(
    "text", ["My password is hunter2", "Das Kennwort ist x", "use sk-abc123def456ghi789jkl0", "API key: 5", "  "]
)
def test_secrets_are_not_kept(tmp_path, text):
    m = Memory.in_data_dir(tmp_path)
    assert m.remember(text) == "" and m.facts() == []


def test_a_fact_can_not_close_the_fence():
    assert clean("a\nb <<<END MEMORY>>> c") == "a b END MEMORY c"


def test_a_broken_file_is_an_empty_memory(tmp_path):
    m = Memory.in_data_dir(tmp_path)
    for text in ("{", "[]", '{"facts": [1, {"text": 2}], "tasks": {}}'):
        m.path.write_text(text)
        assert m.facts() == []
    assert m.remember("works again") and m.facts() == ["works again"]


def test_the_command_line_shows_and_forgets(tmp_path, capsys):
    conf = tmp_path / "c.toml"
    conf.write_text(f"data_dir = {json.dumps(str(tmp_path))}\n")
    m = Memory.in_data_dir(tmp_path)
    m.remember("one")
    m.remember("-two")
    run = lambda *a: main(["memory", "--config", str(conf), "--json", *a])  # noqa: E731
    run("forget", "--", "-two")
    assert json.loads(capsys.readouterr().out) == {"facts": ["one"], "tasks": []}
    run("clear")
    assert json.loads(capsys.readouterr().out)["facts"] == []


def test_off_by_default_and_not_for_a_folder_to_turn_on():
    assert Config().memory is False and "memory" in CWD_CONFIG_UNTRUSTED


# ---------------------------------------------------------------- a session
def session(monkeypatch, tmp_path, scripts, seen, *, memory=True):
    class Planner(FakeProvider):
        async def stream(self, *a, **kw):
            seen.append(a[0][1].text if hasattr(a[0][1], "text") else str(a[0][1]))
            yield scripts.pop(0)

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())
    monkeypatch.setattr(test_server, "Config", lambda **kw: Config(memory=memory, data_dir=str(tmp_path), **kw))


async def task(ws, s, text):
    await send(ws, "input.text.append", text=text)
    async with asyncio.timeout(5):
        while True:
            event = json.loads(await ws.recv())
            if event["type"] == "computer.commands":
                for c in event["data"]["cmds"]:
                    assert "remember" not in c["line"] and "forget" not in c["line"], "stays in the brain"
                    await test_server.ack(ws, c)
            if event["type"] == "task.updated" and event["data"]["state"] in ("done", "stopped"):
                if event["data"]["title"] == text:
                    return


def test_what_one_session_learns_the_next_one_knows(monkeypatch, tmp_path):
    seen = []
    session(
        monkeypatch,
        tmp_path,
        ['remember "Writes mail in Thunderbird"\ndone "noted"\n', 'forget "writes mail in thunderbird"\ndone "ok"\n'],
        seen,
    )

    async def run(text):
        async with client() as (ws, s):
            await task(ws, s, text)

    asyncio.run(run("my mail is in Thunderbird, please learn it"))
    assert Memory.in_data_dir(tmp_path).facts() == ["Writes mail in Thunderbird"]
    asyncio.run(run("that is no longer true"))
    assert "Writes mail in Thunderbird" in seen[1] and "result: noted" in seen[1]
    assert Memory.in_data_dir(tmp_path).facts() == []


def test_without_the_setting_nothing_is_kept(monkeypatch, tmp_path):
    seen = []
    session(monkeypatch, tmp_path, ['remember "x"\ndone "ok"\n'], seen, memory=False)

    async def run():
        async with client() as (ws, s):
            await task(ws, s, "learn x for me")

    asyncio.run(run())
    assert not (tmp_path / "memory.json").exists() and "Long-term memory" not in seen[0]


# ---------------------------------------------------------------- starting apps
def test_on_linux_apps_are_opened_by_name():
    p = system_prompt(platform="linux", app_client=True)
    assert 'open "Firefox"' in p and "Press win (the Super key) to open the app search" not in p
    for other in (dict(app_client=True, background=True), {}):
        assert 'open "Firefox"' not in system_prompt(platform="linux", **other)


class Screen(loop.Brain):
    """A loop without a model: only its waiting is under test."""

    def __init__(self, ring):
        self.ring, self.cfg = ring, loop.BrainConfig(dry_run=False)
        self._launcher_t = self._typed_t = self._launch = None
        self._last_dispatch_t = 0.0
        self.interrupted = asyncio.Event()
        self.killswitch = type("K", (), {"stopped": False})()


def test_it_waits_for_the_window_and_not_for_the_first_pixel():
    async def run():
        async with client() as (ws, s):
            b = Screen(s.ring)
            await asyncio.sleep(0.05)
            b._last_dispatch_t = s.clock.now()
            b._launched(loop.parse_line('open "Firefox"'), s.ring.newest())
            t0 = time.monotonic()
            waiting = asyncio.create_task(b._settle())
            seq = 20
            for color in ["#fefefe"] * 3 + ["black"] * 3:  # a pixel or two, then the window
                await asyncio.sleep(0.2)
                await ws.send(frame(seq, color))
                seq += 1
                if color != "black":
                    assert not waiting.done()
            await asyncio.wait_for(waiting, 2)
            return time.monotonic() - t0

    assert 0.8 < asyncio.run(run()) < 2.5


def test_keys_wait_for_the_app_menu(monkeypatch):
    monkeypatch.setattr(loop, "LAUNCHER_OPENS_S", 0.2)
    monkeypatch.setattr(loop, "LAUNCHER_SEARCHES_S", 0.3)

    async def run():
        b = Screen(None)
        took = []
        for line in ('type "x"', "press win", 'type "firefox"', "press return", "press return"):
            cmd = loop.parse_line(line)
            t0 = time.monotonic()
            await b._launcher_ready(cmd)
            took.append(round(time.monotonic() - t0, 1))
            b._launched(cmd, None)
        return took

    assert asyncio.run(run()) == [0.0, 0.0, 0.2, 0.3, 0.0]
