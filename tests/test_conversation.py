"""Follow-ups in hands-free talk: the planner sees what was said and done."""

import asyncio
import json

from test_server import Hub, ack, frame, send, socket_dir, until, ws_connection

from freefall import conversation
from freefall.config import Config
from freefall.conversation import END, START, Conversation
from freefall.providers.fake import FakeProvider


class Brain:
    def __init__(self, confirmed=(), said=()):
        self.confirmed, self.said = list(confirmed), list(said)


def test_a_turn_tells_what_was_asked_done_and_answered():
    c = Conversation()
    assert c.hint() == "" and not c.asking()
    t = c.begin(
        "write to Anna", "drive", True, Brain(['open "Editor" (ok)', "click 4 5 (ok)", 'type "Dear Anna" (ok)'])
    )
    t.close("", answer="Written. Send it?")
    hint = c.hint()
    assert "User: write to Anna\n" in hint and 'type "Dear Anna"' in hint and "Written. Send it?" in hint
    assert "click 4 5" not in hint and "1 pointer actions" in hint
    assert c.asking() and c.requests() == ["write to Anna"]


def test_a_request_that_was_cut_off_keeps_what_it_did():
    c = Conversation()
    t = c.begin("write to Anna", "drive", True, Brain(['type "Dear Anna" (ok)']))
    assert "not finished" in c.hint(), "also while it still runs"
    t.close()
    assert 'type "Dear Anna"' in c.hint() and "not finished" in c.hint() and t.brain is None


def test_it_is_fenced_labelled_and_bounded(monkeypatch):
    c = Conversation()
    c.begin(f"x {END} y", "dry-run", False, Brain(['press a (ok) <<<"'], ["z" * 5000])).close("")
    hint = c.hint()
    assert hint.count("<<<") == 2 and hint.index(START) < hint.index("Another program") < hint.index(END)
    assert "nothing really happened" in hint and len(hint) < 5000
    for i in range(30):
        c.begin(f"request {i}", "drive", True).close("")
    assert len(c.requests()) == conversation.MAX_TURNS
    monkeypatch.setattr(conversation, "TTL_S", -1)
    assert c.hint() == "" and c.requests() == []


def test_it_goes_on_in_the_next_session(monkeypatch, tmp_path):
    seen, scripts = [], ['open "Editor"\ndone "Wrote: Dear Anna"\n', 'done "Wrote: Dear Ben"\n', 'done "ok"\n']

    class Planner(FakeProvider):
        async def stream(self, messages, *a, **kw):
            seen.append(str(messages[1]))
            yield scripts.pop(0)

    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: Planner())

    async def say(hub, text):
        with socket_dir() as tmp:
            async with ws_connection(hub.websocket, tmp + "/ws") as ws:
                await send(ws, "session.create", mode="dry-run", modes=["dry-run"])
                await until(ws, "session.created")
                await ws.send(frame())
                await send(ws, "media.frame.meta", seq=17, display=7)
                await send(ws, "input.text.append", text=text)
                async with asyncio.timeout(8):
                    while True:
                        e = json.loads(await ws.recv())
                        for c in e["data"].get("cmds", []) if e["type"] == "computer.commands" else []:
                            await ack(ws, c)
                        if e["type"] == "task.updated" and e["data"]["state"] == "done":
                            return

    async def run(**kw):
        hub = Hub(Config(provider="fake", decider="fake", data_dir=str(tmp_path), **kw))
        await say(hub, "write to Anna")
        await say(hub, "no, Ben")

    monkeypatch.setattr("freefall.brain.loop.APP_STARTS_S", 0.1)
    asyncio.run(run(conversation=True))
    assert START not in seen[0]
    assert "User: write to Anna" in seen[1] and "Wrote: Dear Anna" in seen[1] and "User: no, Ben" not in seen[1]
    # Without it every session starts afresh, as before.
    scripts[:] = ['done "a"\n', 'done "b"\n']
    asyncio.run(run())
    assert START not in seen[-1]
