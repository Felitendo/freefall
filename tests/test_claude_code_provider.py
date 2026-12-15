"""The Claude plan provider, against a stand-in for the `claude` CLI."""

import asyncio
import json
import os
import stat
import sys
from types import SimpleNamespace

import pytest

from freefall.cli import claude_plan_check
from freefall.config import Config
from freefall.providers import claude_code, get_provider
from freefall.providers.base import Message, ProviderError

pytestmark = pytest.mark.skipif(not hasattr(os, "getuid"), reason="needs POSIX file ownership")

MSGS = [Message("system", "secret rules"), Message("user", "press save")]

STUB = r"""
import json, os, sys, time
here = os.path.dirname(os.path.abspath(__file__))
mode = open(here + "/mode").read()
arg = [a for a in sys.argv if a.startswith("--system-prompt-file=")][0].split("=", 1)[1]
seen = {"argv": sys.argv[1:], "env": dict(os.environ), "system": open(arg).read(), "file": arg}
seen["stdin"] = json.loads(sys.stdin.readline())
json.dump(seen, open(here + "/seen.json", "w"))
def out(o): print(json.dumps(o), flush=True)
def ev(**e): out({"type": "stream_event", "event": e})
out({"type": "system", "subtype": "init", "tools": ["Bash"] if mode == "tools" else [], "mcp_servers": []})
if mode == "hang":
    open(here + "/pid", "w").write(str(os.getpid())); time.sleep(60)
if mode == "signed-out":
    out({"type": "result", "subtype": "success", "is_error": True, "result": "Not logged in. Please run /login"}); sys.exit(1)
ev(type="message_start", message={"usage": {"input_tokens": 2, "cache_read_input_tokens": 40}})
if mode == "tool-use":
    ev(type="content_block_start", content_block={"type": "tool_use"}); time.sleep(60)
ev(type="content_block_start", content_block={"type": "text"})
for part in ("press ctrl", "+s\n", 'done "ok"\n'):
    ev(type="content_block_delta", delta={"type": "text_delta", "text": part})
ev(type="message_delta", usage={"output_tokens": 9})
out({"type": "result", "subtype": "success", "is_error": False})
"""


@pytest.fixture
def claude(tmp_path, monkeypatch):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(mode=0o755)
    exe = bin_dir / "claude"
    exe.write_text(f"#!{sys.executable}\n{STUB}", encoding="utf-8")
    exe.chmod(exe.stat().st_mode | stat.S_IXUSR)
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-not-for-the-cli")

    def provider(mode="ok"):
        (bin_dir / "mode").write_text(mode)
        return get_provider("claude-code:", Config(claude_bin=str(exe), data_dir=str(tmp_path / "data")))

    return SimpleNamespace(provider=provider, dir=bin_dir, exe=str(exe))


def collect(provider):
    async def go():
        return [c async for c in provider.stream(MSGS)]

    return asyncio.run(go())


def test_streams_lines_without_tools_keys_or_traces(claude):
    p = claude.provider()
    assert p.name == "claude-code:haiku"
    assert "".join(collect(p)) == 'press ctrl+s\ndone "ok"\n'
    assert (p.timing.input_tokens, p.timing.output_tokens) == (42, 9)
    seen = json.loads((claude.dir / "seen.json").read_text())
    for flag in ("--tools=", "--strict-mcp-config", "--setting-sources=", "--no-session-persistence"):
        assert flag in seen["argv"]
    assert "ANTHROPIC_API_KEY" not in seen["env"]
    # The prompt is not on the command line, and its file is gone.
    assert seen["system"] == "secret rules" and "secret rules" not in " ".join(seen["argv"])
    assert not os.path.exists(seen["file"])
    assert seen["stdin"]["message"]["content"][-1]["text"] == "press save"


@pytest.mark.parametrize(
    "mode, why", [("tools", "tools off"), ("tool-use", "does not allow"), ("signed-out", "claude auth login")]
)
def test_fails_closed(claude, mode, why):
    with pytest.raises(ProviderError, match=why):
        collect(claude.provider(mode))


def test_a_hanging_or_stopped_turn_leaves_no_process(claude):
    p = claude.provider("hang")
    p.turn_timeout_s = 1.5
    with pytest.raises(ProviderError, match="longer than"):
        collect(p)
    pid = int((claude.dir / "pid").read_text())
    with pytest.raises(ProcessLookupError):
        for _ in range(100):
            os.kill(pid, 0)
            asyncio.run(asyncio.sleep(0.02))


def test_finds_only_trusted_absolute_programs(claude, tmp_path):
    find = claude_code.find_claude
    nobody = tmp_path / "nobody"
    assert find(None, env={"PATH": str(claude.dir)}, home=nobody) == claude.exe
    assert find(None, env={"PATH": ".:"}, home=nobody) is None
    assert find(Config(claude_bin="claude"), env={}, home=nobody) is None


def test_sign_in_state_names_no_account():
    def state(out):
        return claude_code.login_status("/x/claude", run=lambda argv: SimpleNamespace(stdout=out))

    assert state('{"loggedIn": true, "authMethod": "claude.ai", "email": "a@b.c"}') == "claude"
    assert state('{"loggedIn": false}') == "signed-out"
    assert state("oops") == "unknown"
    cfg = Config(provider="claude-code:")
    line, fix = claude_plan_check(cfg, find=lambda c: "/x/claude", status=lambda c: "signed-out")
    assert "not signed in" in line and "claude auth login" in fix
    assert claude_plan_check(cfg, find=lambda c: "/x/claude", status=lambda c: "claude")[1] is None
