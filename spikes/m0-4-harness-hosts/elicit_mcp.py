#!/usr/bin/env python3
"""Tiny stdio MCP server with one tool that asks the client for input via elicitation/create."""
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n"); sys.stdout.flush()

waiting = {}  # elicitation request id -> original tools/call id
next_id = 1000
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {
            "protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}}, "serverInfo": {"name": "spike", "version": "0.0.1"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {"tools": [{
            "name": "elicit_colour", "description": "Asks the user for their favourite colour and returns it.",
            "inputSchema": {"type": "object", "properties": {}}}]}})
    elif method == "tools/call":
        next_id += 1
        waiting[next_id] = msg["id"]
        send({"jsonrpc": "2.0", "id": next_id, "method": "elicitation/create", "params": {
            "message": "Which colour do you like?",
            "requestedSchema": {"type": "object", "properties": {"colour": {"type": "string", "enum": ["red", "blue"]}}, "required": ["colour"]}}})
    elif method is None and msg.get("id") in waiting:
        call_id = waiting.pop(msg["id"])
        result = msg.get("result", {})
        text = f"elicitation action={result.get('action')} content={json.dumps(result.get('content'))}"
        send({"jsonrpc": "2.0", "id": call_id, "result": {"content": [{"type": "text", "text": text}]}})
    elif "id" in msg and method:
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
