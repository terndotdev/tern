#!/usr/bin/env python3
"""A local ACP agent whose Gemini quota changes when it answers a prompt."""

import json
import os
from pathlib import Path
import sys


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


state = Path(__file__).with_suffix(".json")
args = sys.argv[1:]
if args == ["--version"]:
    print("1.5.12 (fake)")
elif args == ["usage", "--json"]:
    print(state.read_text())
elif args[:1] == ["acp"]:
    session = "6f1c2a52-8a1e-4d7a-9c2b-1d2e3f4a5b6c"
    models = [{"id": "model", "name": "Model", "category": "model", "type": "select",
               "currentValue": "gemini-flash",
               "options": [{"value": "gemini-flash", "name": "Gemini Flash"}]}]
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request or "method" not in request:
            continue
        result = {}
        method = request["method"]
        if method == "initialize":
            result = {"protocolVersion": 1, "agentInfo": {"name": "agy", "version": "1.5.12"}}
        elif method == "session/new":
            result = {"sessionId": session, "configOptions": models,
                      "modes": {"currentModeId": "default", "availableModes": [
                          {"id": "default", "name": "Default"}]}}
        elif method == "session/set_config_option":
            result = {"configOptions": models}
        elif method == "session/prompt":
            profile = os.environ.get("GEMINI_HOME") or str(Path.home() / ".gemini")
            state.with_suffix(".profile").write_text(profile)
            quota = json.loads(state.read_text())
            quota["groups"][0]["buckets"][0]["remaining_fraction"] = 0.65
            updated = state.with_suffix(".tmp")
            updated.write_text(json.dumps(quota))
            updated.replace(state)
            send({"method": "session/update", "params": {"sessionId": session, "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "The synthetic turn completed."},
            }}})
            send({"method": "session/update", "params": {"sessionId": session, "update": {
                "sessionUpdate": "usage_update", "used": 3, "size": 1000,
            }}})
            result = {"stopReason": "end_turn"}
        send({"id": request["id"], "result": result})
else:
    sys.exit(2)
