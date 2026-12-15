"""Claude plan provider: plans through the user's own Claude Code CLI.

`claude-code:` runs the `claude` program the user already installed and signed
in with (`claude auth login`), one short `claude -p` per planner turn. People
with a Claude plan can then run Freefall without an API key. It is the
counterpart of `chatgpt:` and keeps the same rules:

- It finds `claude` in the usual install folders, then absolute PATH folders,
  or takes an absolute `claude_bin` / FREEFALL_CLAUDE_BIN. The file and its
  folder must be owned by root or the user and not writable by others. It is
  never installed or downloaded, and runs with a trimmed environment (no API
  keys, so it is the plan that pays).
- Freefall never reads, copies or forwards the user's Claude credentials. The
  CLI signs in by itself; sign-in state comes from `claude auth status`, whose
  output is classified and never printed.
- Claude Code runs locked down: no built-in tools, no MCP servers, no skills,
  none of the user's settings or hooks, nothing saved, in an empty folder. Its
  first message lists the tools it has; unless that list is empty, or if it
  starts a tool anyway, the step fails closed.
- What it writes is yielded as plain text, so it goes through the same
  LineParser, safety gate and mode as every other provider.
"""

from __future__ import annotations

import asyncio
import json
import os
import tempfile
from pathlib import Path
from typing import Any, AsyncIterator, Callable, Sequence

from . import chatgpt
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

DEFAULT_MODEL = "haiku"  # the fastest one; every turn is one screenshot
SIGN_IN_HINT = "Run `claude auth login` in a terminal and sign in with your Claude account."
INSTALL_HINT = (
    "Freefall could not find a trusted Claude Code CLI. Install it yourself (see claude.com/claude-code), "
    "run `claude auth login`, or set claude_bin / FREEFALL_CLAUDE_BIN to its absolute path."
)
# stdout is one JSON object per line; a line can repeat a whole reply.
LINE_LIMIT = 16 * 1024 * 1024


def find_claude(config: Any = None, env: dict[str, str] | None = None, home: Path | None = None) -> str | None:
    """Absolute path to the user's Claude Code CLI, or None. Looks only; the
    same trust rules as `chatgpt.find_codex`."""
    if chatgpt.ownership_issue():
        return None
    env = dict(os.environ) if env is None else env
    explicit = (getattr(config, "claude_bin", "") or env.get("FREEFALL_CLAUDE_BIN") or "").strip()
    if explicit:
        p = os.path.expanduser(explicit)
        return chatgpt.trusted_executable(p) if os.path.isabs(p) else None
    for folder in dict.fromkeys([*chatgpt._candidate_dirs(home or Path.home()), *chatgpt._path_dirs(env)]):
        if chatgpt._safe_owner(Path(folder)):
            found = chatgpt.trusted_executable(os.path.join(folder, "claude"))
            if found:
                return found
    return None


def child_env(claude: str, env: dict[str, str] | None = None) -> dict[str, str]:
    """The trimmed environment, plus where the user keeps their Claude login."""
    env = dict(os.environ) if env is None else env
    out = chatgpt.child_env(claude, env)
    if env.get("CLAUDE_CONFIG_DIR"):
        out["CLAUDE_CONFIG_DIR"] = env["CLAUDE_CONFIG_DIR"]
    out["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"] = "1"
    return out


def _run(argv: list[str]) -> Any:
    import subprocess

    try:
        return subprocess.run(
            argv,
            capture_output=True,
            text=True,
            timeout=15,
            stdin=subprocess.DEVNULL,
            env=child_env(argv[0]),
            cwd=str(Path.home()),
        )
    except (OSError, subprocess.SubprocessError):
        return None


def login_status(claude: str, run: Callable[[list[str]], Any] = _run) -> str:
    """ "claude", "api-key", "signed-out" or "unknown". The answer names the
    account, so it is classified here and never returned or printed."""
    r = run([claude, "auth", "status"])
    if r is None:
        return "unknown"
    try:
        data = json.loads(r.stdout)
    except (TypeError, ValueError):
        return "unknown"
    if not isinstance(data, dict):
        return "unknown"
    if data.get("loggedIn") is not True:
        return "signed-out"
    return "claude" if data.get("authMethod") == "claude.ai" else "api-key"


def build_input(messages: Sequence[Message], images: Sequence[Frame]) -> tuple[str, str]:
    """(system prompt, the one stdin line). Images go inline, never to disk."""
    system = "\n\n".join(m.content for m in messages if m.role == "system" and m.content)
    convo = [m for m in messages if m.role != "system" and m.content]
    if len(convo) == 1:
        text = convo[0].content
    else:
        text = "\n\n".join(f"[{m.role}]\n{m.content}" for m in convo)
    content: list[dict] = [
        {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
    ]
    content.append({"type": "text", "text": text or "Look at the screen and choose the next commands."})
    return system, json.dumps({"type": "user", "message": {"role": "user", "content": content}}) + "\n"


class ClaudeCodeProvider:
    """Plans with the user's Claude plan through their own Claude Code CLI."""

    supports_images = True
    supports_audio_in = False
    coordinate_space = "pixels"

    def __init__(
        self,
        model: str = "",
        *,
        claude_bin: str | None = None,
        workdir: str | None = None,
        effort: str = "low",
        turn_timeout_s: float = 90.0,
    ):
        self.model = DEFAULT_MODEL if model in ("", "default") else model
        self.name = f"claude-code:{self.model}"
        self.claude_bin = claude_bin
        self.workdir = workdir or tempfile.gettempdir()
        self.effort = effort
        self.turn_timeout_s = turn_timeout_s
        self.timing = StreamTiming()

    def argv(self, system_file: str) -> list[str]:
        if not self.claude_bin:
            raise ProviderError(chatgpt.ownership_issue() or INSTALL_HINT)
        argv = [self.claude_bin, "-p", f"--model={self.model}", "--verbose"]
        argv += ["--input-format=stream-json", "--output-format=stream-json", "--include-partial-messages"]
        argv += ["--tools=", "--strict-mcp-config", "--setting-sources=", "--disable-slash-commands"]
        argv += ["--no-session-persistence", f"--system-prompt-file={system_file}"]
        if self.effort:
            argv.append(f"--effort={self.effort}")
        return argv

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        self.timing = StreamTiming()
        system, line = build_input(messages, images)
        Path(self.workdir).mkdir(mode=0o700, parents=True, exist_ok=True)
        # A file (0600), not an argument: other users can read command lines.
        fd, system_file = tempfile.mkstemp(prefix="freefall-", suffix=".txt")
        proc = None
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                f.write(system)
            argv = self.argv(system_file)
            try:
                proc = await asyncio.create_subprocess_exec(
                    *argv,
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.DEVNULL,
                    env=child_env(argv[0]),
                    cwd=self.workdir,
                    limit=LINE_LIMIT,
                )
            except OSError as exc:
                raise ProviderError(f"the Claude Code CLI did not start: {exc.strerror or exc}") from exc
            try:
                proc.stdin.write(line.encode())
                await proc.stdin.drain()
                proc.stdin.close()
            except (BrokenPipeError, ConnectionResetError):
                pass  # it ended early; what it printed says why
            locked = False
            # A deadline per read, not asyncio.timeout(): that would span the
            # yields below and could cancel the brain's own task.
            loop = asyncio.get_running_loop()
            deadline = loop.time() + self.turn_timeout_s
            while True:
                raw = await asyncio.wait_for(proc.stdout.readline(), max(deadline - loop.time(), 0.01))
                if not raw:
                    raise ProviderError(f"the Claude Code CLI stopped without an answer. {SIGN_IN_HINT}")
                try:
                    msg = json.loads(raw)
                except ValueError:
                    continue
                kind = msg.get("type")
                if kind == "system" and msg.get("subtype") == "init":
                    if msg.get("tools") != [] or msg.get("mcp_servers"):
                        raise ProviderError(
                            "this Claude Code CLI did not turn its tools off, so Freefall will not use it. "
                            "Update it (`claude update`) and try again."
                        )
                    locked = True
                elif kind == "stream_event":
                    if not locked:
                        raise ProviderError("the Claude Code CLI did not say which tools it has")
                    text = self._event(msg.get("event") or {})
                    if text:
                        self.timing.mark_token()
                        yield text
                elif kind == "result":
                    if msg.get("is_error") or msg.get("subtype") != "success":
                        raise ProviderError(_why(msg))
                    return
        except TimeoutError as exc:
            raise ProviderError(f"the Claude turn took longer than {self.turn_timeout_s:.0f} s") from exc
        finally:
            # Done or stopped (Esc twice, a new utterance, an error): never
            # leave one running. A killed process is gone in milliseconds.
            if proc is not None:
                try:
                    proc.kill()
                except ProcessLookupError:
                    pass
                try:
                    await asyncio.wait_for(proc.wait(), 2)
                except TimeoutError:
                    pass
            try:
                os.unlink(system_file)
            except OSError:
                pass
            self.timing.mark_done()

    def _event(self, ev: dict) -> str | None:
        kind = ev.get("type")
        if kind == "message_start":
            self.timing.mark_headers()
            usage = (ev.get("message") or {}).get("usage") or {}
            parts = ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")
            self.timing.input_tokens = sum(usage.get(p) or 0 for p in parts)
        elif kind == "message_delta":
            self.timing.output_tokens = (ev.get("usage") or {}).get("output_tokens")
        elif kind == "content_block_start":
            block = (ev.get("content_block") or {}).get("type")
            if block not in ("text", "thinking", "redacted_thinking"):
                raise ProviderError(f"Claude Code started a {block} step, which Freefall does not allow")
        elif kind == "content_block_delta":
            delta = ev.get("delta") or {}
            return delta.get("text") if delta.get("type") == "text_delta" else None
        return None


def _why(result: dict) -> str:
    text = str(result.get("result") or result.get("subtype") or "unknown error")[:240]
    if "login" in text.lower() or "authenticat" in text.lower():
        return f"the Claude Code CLI is not signed in. {SIGN_IN_HINT}"
    return f"Claude Code: {text}"


def create(model: str, config: Any) -> ClaudeCodeProvider:
    data_dir = Path(getattr(config, "data_dir", "") or Path.home() / ".freefall").expanduser()
    return ClaudeCodeProvider(
        model,
        claude_bin=find_claude(config),
        workdir=str(data_dir / "claude-workdir"),
        effort=getattr(config, "claude_effort", "low"),
    )
