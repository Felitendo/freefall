"""Hands-free talk (`serve --conversation`) and Return without a question
(`serve --allow-enter`). No model calls, no network, no OS input."""

import asyncio
import json

import pytest

import test_elements
import test_gate_round3
import test_server
from test_server import HEADER, ack, client, send, until

from freefall.audio.utterance import is_filler
from freefall.commands import parse_line
from freefall.config import CWD_CONFIG_UNTRUSTED, Config
from freefall.decide.fake import FakeDecider
from freefall.providers.fake import FakeProvider
from freefall.safety.gate import SafetyGate


# ---------------------------------------------------------------- Return
def verdict(line, gate=None, held=(), **kw):
    gate = gate or SafetyGate(FakeDecider({"risk": 0}), allow_enter=True, platform="linux")
    return asyncio.run(gate.assess(parse_line(line), None, "Task: send Bob the report", held=held, **kw))


SEND_BUTTON = dict(n=1, role="button", title="Send", x=1, y=1, w=9, h=9)


@pytest.mark.parametrize("line", ["press return", "press enter", r'type "one\ntwo"', 'type "hello world"'])
def test_return_never_asks_once_the_user_allowed_it(line):
    assert verdict(line).action == "allow"
    asks = SafetyGate(FakeDecider({"risk": 0}), platform="linux")
    assert verdict(line, asks).action == "confirm", "off by default"


def test_return_is_allowed_on_any_button_and_whatever_the_score():
    gate = SafetyGate(FakeDecider({"risk": 4}), allow_enter=True, platform="linux")
    assert verdict("press return", gate, targets=[SEND_BUTTON]).action == "allow"


@pytest.mark.parametrize(
    "line, held, kw",
    [
        ("press ctrl+return", (), {}),
        ("press return", ("control",), {}),
        ("press return", ("mouse",), {}),
        ("press space", (), {}),
        ("click 4 4", (), dict(targets=[SEND_BUTTON])),
        (r'type "a\tb c"', (), {}),
    ],
)
def test_everything_else_still_asks(line, held, kw):
    assert verdict(line, held=held, **kw).action == "confirm"


def test_dangerous_shell_text_stays_denied():
    assert verdict(r'type "rm -rf ~\n"').action == "deny"


def test_a_key_that_goes_down_in_the_meantime_asks():
    gate = SafetyGate(FakeDecider({"risk": 0}), allow_enter=True, platform="linux")
    v = verdict("press return", gate)
    gate.held.add("option")
    assert gate.ordered_verdict(parse_line("press return"), v).action == "confirm"


def test_a_folder_can_not_allow_it():
    assert "allow_enter" in CWD_CONFIG_UNTRUSTED
    assert Config().allow_enter is False and Config().conversation is False


# ---------------------------------------------------------------- talking
@pytest.fixture
def talk(monkeypatch):
    """A session that hears `said`, one entry per utterance, and a planner
    that works on every request until it is stopped."""
    said, asked = [], []

    class STT:
        async def transcribe(self, pcm, rate):
            await asyncio.sleep(0.02)
            return said.pop(0)

    class Planner(FakeProvider):
        async def stream(self, *a, **kw):
            asked.append(str(a) + str(kw))
            await asyncio.sleep(30)
            yield 'done "ok"'

    monkeypatch.setattr("freefall.server.session.make_stt", lambda *a: STT())
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())
    monkeypatch.setattr(test_server, "Config", lambda **kw: Config(conversation=True, **kw))
    return said, asked


async def speak(ws):
    await ws.send(HEADER.pack(2, 0, 1) + b"\x00\x10\x00\xf0" * 400)
    await send(ws, "input.audio.end")


def test_the_next_request_takes_the_place_of_the_running_one(talk):
    said, asked = talk
    said += ["write to Anna", "no, the calendar"]

    async def run():
        async with client() as (ws, s):
            await speak(ws)
            await until(ws, "task.updated", title="write to Anna", state="active")
            await speak(ws)
            await until(ws, "task.updated", title="write to Anna", state="stopped")
            await until(ws, "task.updated", title="no, the calendar", state="active")
            [(title, result, user)] = s.history
            assert title == "write to Anna" and result.startswith("not finished") and user
            await ws.send(test_server.frame(18))  # after a stop only a new picture counts
            async with asyncio.timeout(3):
                while len(asked) < 2:
                    await asyncio.sleep(0.01)
            assert "User: write to Anna" in asked[1] and "(not finished: the user spoke again" in asked[1]

    asyncio.run(run())


def test_two_quick_sentences_are_both_heard_in_order(talk):
    said, _ = talk
    said += ["first", "second"]

    async def run():
        async with client() as (ws, s):
            await speak(ws)
            await speak(ws)
            await until(ws, "task.updated", title="first", state="active")
            await until(ws, "task.updated", title="second", state="active")

    asyncio.run(run())


def test_stop_ends_the_task_and_the_next_sentence_still_counts(talk):
    said, _ = talk
    said += ["write to Anna", "Stopp!", "scroll somewhere nice"]

    async def run():
        async with client() as (ws, s):
            await speak(ws)
            await until(ws, "task.updated", title="write to Anna", state="active")
            await speak(ws)
            await speak(ws)
            await until(ws, "task.updated", title="write to Anna", state="stopped")
            await until(ws, "error", code="audio_empty")
            await until(ws, "task.updated", title="scroll somewhere nice", state="active")

    asyncio.run(run())


def test_noise_and_agreement_leave_a_running_task_alone(talk):
    said, _ = talk
    said += ["write to Anna", "", "Mhm, okay."]

    async def run():
        async with client() as (ws, s):
            await speak(ws)
            await until(ws, "task.updated", title="write to Anna", state="active")
            for _ in range(2):
                await speak(ws)
                await until(ws, "error", code="audio_empty")
                assert s.turn_busy()

    asyncio.run(run())


def test_yes_counts_only_as_an_answer(talk, monkeypatch):
    said, _ = talk
    said += ["okay", "write to Anna", "yes"]

    class Asks(FakeProvider):
        async def stream(self, *a, **kw):
            yield 'done "Shall I send it?"'

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Asks())

    async def run():
        async with client() as (ws, s):
            await speak(ws)
            await until(ws, "error", code="audio_empty")
            await speak(ws)
            async with asyncio.timeout(3):
                while not s.question or s.turn_busy():
                    event = json.loads(await ws.recv())
                    if event["type"] == "computer.commands":
                        for c in event["data"]["cmds"]:
                            await ack(ws, c)
                await speak(ws)
                while [t.title for t in s.tasks.list()] != ["write to Anna", "yes"]:
                    await asyncio.sleep(0.01)

    asyncio.run(run())


def test_fillers():
    assert is_filler("Ähm...", True) and is_filler("Danke!", True)
    assert is_filler("Ja, genau.", False) and not is_filler("Ja, genau.", True)
    assert not is_filler("No, the other one", False) and not is_filler("Nein", False)


@pytest.mark.parametrize("allowed", [True, False])
def test_return_over_the_wire(monkeypatch, allowed):
    """A real session: Return runs at once when allowed, and asks otherwise."""
    monkeypatch.setattr(test_elements, "Config", lambda **kw: Config(allow_enter=allowed, **kw))
    ran, asked = asyncio.run(test_gate_round3.replay(monkeypatch, [], ['press return\ndone "ok"\n']))
    assert ("press return" in ran, asked == []) == (allowed, allowed)
