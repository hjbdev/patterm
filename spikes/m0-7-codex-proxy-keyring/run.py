"""Loopback-only fixtures for the real Codex and Claude CLIs."""
import argparse
import http.server
import json
import os
from pathlib import Path
import queue
import re
import secrets
import shlex
import socketserver
import stat
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parent
BIN = ROOT / "target/debug"
START = time.monotonic()
TTL = 8
HEADER = "X-Patterm-Mcp-Authorization"
TOOL = {"name": "ping", "description": "Return pong", "inputSchema": {"type": "object"}}
PORTS = {"flow": 47170, "codex-expiry": 47173, "claude-expiry": 47176, "claude-authorization": 47176}
PORT = PORTS.get(sys.argv[1] if len(sys.argv) > 1 else "", 47170)
PROVIDER = f"http://127.0.0.1:{PORT}"
MCP = f"http://127.0.0.1:{PORT + 1}"
CLAUDE = f"http://127.0.0.1:{PORT + 2}"


def log(message):
    print(f"+{time.monotonic() - START:6.2f}s {message}", flush=True)


def mcp_result(request):
    method = request.get("method")
    return {
        "initialize": {
            "protocolVersion": request.get("params", {}).get("protocolVersion", "2025-03-26"),
            "serverInfo": {"name": "expiry", "version": "0.1"},
            "capabilities": {"tools": {}},
        },
        "tools/list": {"tools": [TOOL]},
        "tools/call": {"content": [{"type": "text", "text": "pong"}]},
        "ping": {},
    }.get(method)


def stdio():
    for line in sys.stdin:
        request = json.loads(line)
        if "id" in request:
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": mcp_result(request)}), flush=True)


class ShimEndpoint(socketserver.StreamRequestHandler):
    def handle(self):
        for line in self.rfile:
            request = json.loads(line)
            server = self.server
            op = request["op"]
            if request.get("identity") != server.identity:
                self.wfile.write(json.dumps({"id": request["id"], "error": "identity mismatch"}).encode() + b"\n")
                continue
            # The shim blocks waiting for this response, so ps sees it live.
            argv = subprocess.check_output(["ps", "-eww", "-o", "args="], text=True)
            with server.lock:
                if op not in server.checked:
                    relevant = [row for row in argv.splitlines()
                                if ("file-shim" in row or "unix://" in row) and str(ROOT) in row]
                    matches = sum(server.identity in row for row in argv.splitlines())
                    log(f"IPC {op} identity matched; ps matching spike rows={len(relevant)}, identity occurrences={matches}")
                    for row in relevant:
                        if "--listen unix://" in row:
                            log("ps codex configuration carries identity file path: "
                                + str("PATTERM_MCP_IDENTITY_FILE=" in row))
                        else:
                            log("ps " + row.replace(str(BIN), "<bin>").replace(server.identity, "[CANARY]"))
                    assert relevant and matches == 0
                    server.checked.add(op)
                if op == "mcp-proxy-headers":
                    harness = request["server"]
                    issued = server.tokens[harness]
                    token = secrets.token_urlsafe(24)
                    generation = len(issued) + 1
                    issued[token] = generation, time.monotonic()
                    log(f"{harness} helper called generation={generation}")
                    result = {"headers": {server.header(harness): f"Bearer {token}"}}
                elif op == "catalog":
                    result = [TOOL]
                elif op == "mcp-exec":
                    result = {"command": sys.executable, "args": [__file__, "stdio"]}
                else:
                    result = {}
            self.wfile.write(json.dumps({"id": request["id"], "result": result}).encode() + b"\n")


class ShimServer(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True

    def __init__(self, path, identity, claude_authorization):
        super().__init__(path, ShimEndpoint)
        self.identity = identity
        self.lock = threading.Lock()
        self.checked = set()
        self.bearer_checked = set()
        self.tokens = {harness: {} for harness in ("codex", "claude")}
        self.claude_authorization = claude_authorization

    def header(self, harness):
        return "Authorization" if harness == "claude" and self.claude_authorization else HEADER


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def request_body(self):
        return json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")

    def send_body(self, status, body=b"", content_type="application/json"):
        if isinstance(body, dict):
            body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def sse(self, events):
        body = "".join(f'event: {event["type"]}\ndata: {json.dumps(event)}\n\n' for event in events)
        self.send_body(200, body.encode(), "text/event-stream")


class ExpiringMcp(Handler):
    def process(self):
        harness = self.path.strip("/")
        request = self.request_body() if self.command == "POST" else {}
        method = request.get("method", self.command)
        presented = self.headers.get(self.server.shim.header(harness), "").removeprefix("Bearer ")
        with self.server.shim.lock:
            shim = self.server.shim
            generation, issued = shim.tokens.get(harness, {}).get(presented, (0, 0))
            if generation and harness not in shim.bearer_checked:
                argv = subprocess.check_output(["ps", "-eww", "-o", "args="], text=True)
                matches = sum(presented in row for row in argv.splitlines())
                log(f"{harness} ps proxy bearer occurrences={matches}")
                assert matches == 0
                shim.bearer_checked.add(harness)
        age = time.monotonic() - issued
        status = 401
        if generation and age < TTL:
            status = 405 if self.command != "POST" else 200 if "id" in request else 202
        marker_ok = harness != "codex" or self.headers.get("Authorization") == "Bearer patterm-managed"
        log(f"{harness} {method} gen={generation} age={age if generation else 0:.2f}s -> {status} public-marker-ok={marker_ok}")
        if status == 401:
            self.send_body(401, b"Expired proxy credentials", "text/plain")
        elif status == 200:
            result = mcp_result(request)
            reply = {"jsonrpc": "2.0", "id": request["id"]}
            if result is None:
                reply["error"] = {"code": -32601, "message": "Method not found"}
            else:
                reply["result"] = result
            self.send_body(200, reply)
        else:
            self.send_body(status)

    do_GET = do_POST = do_DELETE = process


class Responses(Handler):
    def do_POST(self):
        request = self.request_body()
        items = request.get("input", [])
        encoded = json.dumps(items)
        command_done = any(item.get("type") == "function_call_output" for item in items)
        tools = {tool.get("name") for tool in request.get("tools", [])}
        log(f"Responses {self.path} command_output={command_done} shell_tools={sorted(tools & {'shell_command', 'exec_command'})}")
        if "Wait." in encoded:
            time.sleep(2)

        response_id = "resp_" + secrets.token_hex(8)
        if "Run approved printf OK." in encoded and not command_done:
            tool = "exec_command" if "exec_command" in tools else "shell_command"
            args = {"cmd" if tool == "exec_command" else "command": "printf OK",
                    "sandbox_permissions": "require_escalated", "justification": "Harmless spike printf"}
            item = {"type": "function_call", "id": "fc_m07", "call_id": "call_m07",
                    "name": tool, "arguments": json.dumps(args), "status": "completed"}
        else:
            item = {"type": "message", "id": "msg_m07", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "OK", "annotations": []}]}

        response = {"id": response_id, "object": "response", "model": request.get("model"),
                    "status": "completed", "output": [item],
                    "usage": {"input_tokens": 2, "output_tokens": 1, "total_tokens": 3}}
        self.sse([
            {"type": "response.created", "response": {**response, "output": [], "status": "in_progress"}},
            {"type": "response.output_item.added", "output_index": 0, "item": item},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": response},
        ])


class Anthropic(Handler):
    def do_POST(self):
        request = self.request_body()
        if self.path.startswith("/v1/messages/count_tokens"):
            self.send_body(200, {"input_tokens": 4})
            return
        if not self.path.startswith("/v1/messages"):
            self.send_body(404, {"error": "not a fixture route"})
            return
        tool = next((t["name"] for t in request.get("tools", []) if t.get("name") == "mcp__expiry__ping"), None)
        prompts = re.findall(r"Call ping once \[(\d+)\]", json.dumps(request["messages"]))
        turn = prompts[-1] if prompts else None
        with self.server.lock:
            use_tool = bool(tool and turn and turn not in self.server.scripted)
            if use_tool:
                self.server.scripted.add(turn)
        log(f"Claude Messages fixture turn={turn} tool-visible={bool(tool)} emit-tool={use_tool}")
        block = ({"type": "tool_use", "id": "toolu_" + secrets.token_hex(8), "name": tool, "input": {}}
                 if use_tool else {"type": "text", "text": "OK"})
        reason = "tool_use" if use_tool else "end_turn"
        message = {"id": "msg_" + secrets.token_hex(8), "type": "message", "role": "assistant",
                   "model": request["model"], "content": [block], "stop_reason": reason,
                   "stop_sequence": None, "usage": {"input_tokens": 4, "output_tokens": 2}}
        if not request.get("stream"):
            self.send_body(200, message)
            return
        empty_block = block if use_tool else {**block, "text": ""}
        delta = ({"type": "input_json_delta", "partial_json": "{}"} if use_tool
                 else {"type": "text_delta", "text": "OK"})
        self.sse([
            {"type": "message_start", "message": {**message, "content": [], "stop_reason": None}},
            {"type": "content_block_start", "index": 0, "content_block": empty_block},
            {"type": "content_block_delta", "index": 0, "delta": delta},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": reason, "stop_sequence": None},
             "usage": {"output_tokens": 2}},
            {"type": "message_stop"},
        ])


def background(server):
    threading.Thread(target=server.serve_forever, daemon=True).start()


def helper(identity_file, ipc, harness):
    return (
        f"PATTERM_MCP_IDENTITY_FILE={shlex.quote(str(identity_file))} "
        f"PATTERM_MCP_SOCKET={shlex.quote(str(ipc))} "
        + shlex.join([str(BIN / "file-shim"), "--mcp-proxy-headers", harness])
    )


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def codex_session(scratch, socket_path, ipc, identity_file, phase, resume_id=None):
    codex_home = scratch / "codex"
    codex_home.mkdir(exist_ok=True)
    env = {**os.environ, "CODEX_HOME": str(codex_home), "PATTERM_MCP_PROXY": "patterm-managed"}
    env.pop("PATTERM_MCP_IDENTITY", None)
    if socket_path.exists():
        socket_path.unlink()
    opts = {
        "model": "gpt-5.4-mini",
        "model_reasoning_effort": "low",
        "model_provider": "spike",
        "model_providers.spike.name": "Local scripted fixture",
        "model_providers.spike.base_url": f"{PROVIDER}/v1",
        "model_providers.spike.wire_api": "responses",
        "model_providers.spike.requires_openai_auth": False,
        "approval_policy": "on-request",
        "approvals_reviewer": "user",
    }
    delivery = {
        "patterm.command": str(BIN / "file-shim"),
        "patterm.env.PATTERM_MCP_IDENTITY_FILE": str(identity_file),
        "patterm.env.PATTERM_MCP_SOCKET": str(ipc),
        "wrapped.command": str(BIN / "file-shim"),
        "wrapped.args": ["--mcp-exec", "wrapped"],
        "wrapped.env.PATTERM_MCP_IDENTITY_FILE": str(identity_file),
        "wrapped.env.PATTERM_MCP_SOCKET": str(ipc),
    }
    if phase == "proxy":
        delivery.update({
            "expiry.url": f"{MCP}/codex",
            "expiry.bearer_token_env_var": "PATTERM_MCP_PROXY",
            "expiry.http_headers_helper": helper(identity_file, ipc, "codex"),
        })
    opts.update({f"mcp_servers.{key}": val for key, val in delivery.items()})
    overrides = [part for key, val in opts.items() for part in ("-c", f"{key}={json.dumps(val)}")]
    with (scratch / f"codex-{phase}.stderr").open("w+") as stderr:
        app = subprocess.Popen(["codex", *overrides, "app-server", "--listen", f"unix://{socket_path}"],
                               cwd=socket_path.parent, env=env, stdin=subprocess.DEVNULL, stdout=stderr, stderr=stderr)
        log(f"Codex {phase} PID={app.pid}")
        try:
            for _ in range(100):
                if socket_path.exists() or app.poll() is not None:
                    break
                time.sleep(0.05)
            cmd = [BIN / "probe", socket_path, phase]
            if resume_id:
                cmd.append(resume_id)
            probe = subprocess.Popen(cmd, cwd=socket_path.parent, stdout=subprocess.PIPE, text=True)
            log(f"Rust WS client PID={probe.pid}")
            thread_id = None
            try:
                for line in probe.stdout:
                    log(line.rstrip())
                    if line.startswith("THREAD_ID="):
                        thread_id = line.strip().split("=", 1)[1]
                if probe.wait() or app.poll() not in (None, 0):
                    stderr.seek(0)
                    print(stderr.read()[-4000:], file=sys.stderr)
                    raise RuntimeError(f"Codex {phase} failed")
            finally:
                stop(probe)
            return thread_id
        finally:
            stop(app)


def claude_session(scratch, ipc, identity_file, authorization):
    env = {**os.environ, "CLAUDE_CONFIG_DIR": str(scratch / "claude"),
           "ANTHROPIC_BASE_URL": CLAUDE, "ANTHROPIC_API_KEY": "m07-fixture-placeholder",
           "ENABLE_TOOL_SEARCH": "false", "MCP_CONNECTION_NONBLOCKING": "0",
           "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
    for key in ("CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"):
        env.pop(key, None)
    config = scratch / "mcp.json"
    config.write_text(json.dumps({"mcpServers": {"expiry": {
        "type": "http", "url": f"{MCP}/claude", "headersHelper": helper(identity_file, ipc, "claude"),
        "alwaysLoad": True
    }}}))
    cmd = ["claude", "--print", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json",
           "--model", "haiku", "--setting-sources", "", "--mcp-config", str(config), "--strict-mcp-config",
           "--allowedTools", "mcp__expiry__ping"]
    with (scratch / "claude.stderr").open("w+") as stderr:
        proc = subprocess.Popen(cmd, cwd=ipc.parent, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=stderr, text=True, bufsize=1)
        log(f"Claude PID={proc.pid}")
        replies = queue.Queue()

        def read():
            for line in proc.stdout:
                replies.put(json.loads(line))
            replies.put(None)

        threading.Thread(target=read, daemon=True).start()
        try:
            delays = (0, 1, 10) if authorization else (0, 1, 10, 4, 25)
            for turn, delay in enumerate(delays, 1):
                time.sleep(delay)
                saw_pong = False
                request = {"type": "user", "message": {"role": "user", "content": f"Call ping once [{turn}]."}}
                proc.stdin.write(json.dumps(request) + "\n")
                proc.stdin.flush()
                while True:
                    message = replies.get(timeout=40)
                    if message is None:
                        stderr.seek(0)
                        raise RuntimeError(f"Claude exited: {stderr.read()[-3000:]}")
                    if message["type"] == "result":
                        log(f"Claude turn delay={delay}s {message['subtype']} {message.get('result', '')!r}")
                        if delay < 2:
                            assert saw_pong, "Claude did not get pong before expiration"
                        break
                    if message["type"] == "system" and message.get("subtype") == "init":
                        log(f"Claude MCP status={message.get('mcp_servers')}, model={message.get('model')}")
                    if message["type"] in ("assistant", "user"):
                        for block in message.get("message", {}).get("content", []):
                            if isinstance(block, dict) and block.get("type") == "tool_result":
                                log(f"Claude tool result: {block.get('content')}")
                                saw_pong |= "pong" in json.dumps(block.get("content")) and not block.get("is_error")
        finally:
            stop(proc)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=[*PORTS, "stdio"])
    case = parser.parse_args().case
    if case == "stdio":
        stdio()
        return
    os.umask(0o077)
    (ROOT / "runtime").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="m07-", dir=ROOT / "runtime") as data, \
         tempfile.TemporaryDirectory(prefix="m07-") as sockets:
        scratch = Path(data)
        ipc = Path(sockets) / "shim.sock"
        socket = Path(sockets) / "codex.sock"
        identity_file = scratch / "identity"
        identity = secrets.token_urlsafe(32)
        with os.fdopen(os.open(identity_file, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as file:
            file.write(identity)
        log(f"Identity mode={stat.S_IMODE(identity_file.stat().st_mode):04o}")
        authorization = case == "claude-authorization"
        with ShimServer(str(ipc), identity, authorization) as shim, \
             http.server.ThreadingHTTPServer(("127.0.0.1", PORT + 1), ExpiringMcp) as mcp, \
             http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Responses) as responses, \
             http.server.ThreadingHTTPServer(("127.0.0.1", PORT + 2), Anthropic) as anthropic:
            mcp.shim = shim
            anthropic.lock = threading.Lock()
            anthropic.scripted = set()
            log(f"Fixture server PID={os.getpid()}")
            for server in (shim, mcp, responses, anthropic):
                background(server)
            if case == "flow":
                thread = codex_session(scratch, socket, ipc, identity_file, "flow")
                codex_session(scratch, socket, ipc, identity_file, "resume", thread)
                assert {"catalog", "mcp-exec"} <= shim.checked
            elif case == "codex-expiry":
                codex_session(scratch, socket, ipc, identity_file, "proxy")
                assert "mcp-proxy-headers" in shim.checked and "codex" in shim.bearer_checked
            else:
                claude_session(scratch, ipc, identity_file, authorization)
                assert "mcp-proxy-headers" in shim.checked and "claude" in shim.bearer_checked


if __name__ == "__main__":
    main()
