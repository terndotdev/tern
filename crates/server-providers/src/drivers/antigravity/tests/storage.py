#!/usr/bin/env python3
"""Synthetic storage contract. No OS credential APIs or real accounts."""
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
root = Path(__file__).parent
if args == ["--version"]:
    if (root / "version").exists():
        print((root / "version").read_text())
        sys.exit(0)
    print("1.5.30 (fixture)")
    sys.exit(0)

key = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE"
# Model a CLI accepting the setting used by managed usage. This does not
# establish which literals any official version accepts.
forced = os.getenv(key) == "true" and sum(k.upper() == key for k in os.environ) == 1
if (root / "legacy").exists():
    forced = os.getenv("AGY_ACP_FORCE_FILE_STORAGE") == "1"
home = Path(os.environ["GEMINI_HOME"])
if args == ["usage", "--json"]:
    home = Path(os.environ["HOME"]) / ".gemini"
elif args[:1] != ["acp"] or home != Path(args[args.index("--gemini-dir") + 1]):
    sys.exit(2)
directory = "antigravity-cli" if args == ["usage", "--json"] else args[args.index("--app-data-dir") + 1]
store = home / directory / "antigravity-oauth-token"
if not forced or (root / "unsupported").exists():
    store = root / "system"

def account():
    if not store.exists():
        return None
    return json.loads(store.read_text())["id_token_email"].split("@")[0]

if args == ["usage", "--json"]:
    remaining = {"A": 0.8, "B": 0.6}[account()]
    print(json.dumps({"groups": [{"name": "Gemini Models", "buckets": [
        {"id": "gemini_5h", "window": "5 hours", "remaining_fraction": remaining}]}]}))
    sys.exit(0)

if "--login" in args:
    print("https://accounts.google.com/o/oauth2/auth?client_id=x&redirect_uri="
          "https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&state=s1", flush=True)
    name = {"4/fixture-A": "A", "4/fixture-B": "B"}[input().strip()]
    store.parent.mkdir(parents=True, exist_ok=True)
    store.write_text(json.dumps({"token": {"refresh_token": "fixture-" + name},
                                 "id_token_email": name + "@example.invalid"}))
    sys.exit(0)

for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg or "method" not in msg:
        continue
    method = msg["method"]
    reply = {"jsonrpc": "2.0", "id": msg["id"], "result": {}}
    name = account()
    if method == "initialize":
        reply["result"] = {"protocolVersion": 1, "agentInfo": {"name": "agy", "version": "1.5.30"},
                           "agentCapabilities": {"auth": {"logout": True}}}
    elif not name or (method == "logout" and (home / "refuse-logout").exists()):
        del reply["result"]
        reply["error"] = {"code": -32000, "message": "Authentication required"}
    elif method == "logout":
        # macOS can expose the same temporary directory under /var and /private/var.
        cwd = Path.cwd()
        assert cwd.samefile(os.environ["HOME"])
        assert not cwd.samefile(home)
        assert os.environ["DBUS_SESSION_BUS_ADDRESS"] == "disabled:"
        store.unlink()
    elif method == "session/new":
        reply["result"] = {"sessionId": "6f1c2a52-8a1e-4d7a-9c2b-1d2e3f4a5b6c",
            "_meta": {"antigravity": {"tier": {"name": {"A": "Google AI Pro", "B": "Google AI Ultra"}.get(name)}}},
            "configOptions": [{"id": "model", "name": "Model", "category": "model",
                "type": "select", "currentValue": "flash",
                "options": [{"value": "flash", "name": "Gemini Flash"}]}]}
        (home / "model-account").write_text(name)
    elif method == "session/prompt":
        reply["result"] = {"stopReason": "end_turn", "account": name}
    print(json.dumps(reply), flush=True)
